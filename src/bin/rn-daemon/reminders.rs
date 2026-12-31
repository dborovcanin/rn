//! Shows reminders when they are due, as desktop notifications. One timer is
//! set for the next of them, and none runs without one. A reminder counts as
//! shown once the notification service has it: at login the daemon can be up
//! before that service, and what fails is tried again.

use gtk4::prelude::*;
use gtk4::{gio, glib};
use rn::clipboard::now;
use rn::markdown::source::plain;
use rn::planner::{Due, Item, Planner};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Seconds after its time from which a reminder was missed.
const LATE: i64 = 90;
/// What could not be shown is tried again after 2, 4, 8, 16 and 32 seconds,
/// then every minute with the launcher's tick.
const RETRIES: u32 = 5;
/// So many notifications are put up at a time: each takes a program, whose
/// start holds the window.
const AT_ONCE: usize = 2;
/// For how long those that are up are gathered, to note them together.
const GATHER: Duration = Duration::from_millis(50);
/// Reminders listed in the one notification for several missed, and lines of
/// the details of one.
const LISTED: usize = 6;
/// Characters of a title or a line that a notification has. A program takes
/// no argument of more than 128 KB.
const LONGEST: usize = 500;

pub struct Reminders {
    /// Else why there is none.
    planner: RefCell<Result<Planner, String>>,
    timer: Option<Timer>,
    /// The items in a notification that is not up yet, or not noted.
    pending: RefCell<HashSet<i64>>,
    /// Notifications that are not up yet.
    sending: Cell<usize>,
    /// What is up, to be noted.
    shown: RefCell<Vec<Due>>,
    /// An error to tell the user of.
    untold: RefCell<Option<String>>,
    retries: Cell<u32>,
    /// Shows a day's items.
    open: Box<dyn Fn(chrono::NaiveDate)>,
    /// Called after each change.
    changed: Box<dyn Fn()>,
    me: Weak<Self>,
}

struct Notice {
    summary: String,
    /// Markup.
    body: String,
    actions: &'static [&'static str],
}

const ONE: &[&str] = &[
    "--action=default=Open",
    "--action=snooze-10=Snooze 10 minutes",
    "--action=snooze-60=Snooze 1 hour",
    "--action=done=Done",
];
const SEVERAL: &[&str] = &["--action=default=Open"];

impl Reminders {
    /// Reads the planner in the background, then shows what is due.
    pub fn start(
        open: impl Fn(chrono::NaiveDate) + 'static,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let timer = Timer::new()
            .inspect_err(|error| eprintln!("rn: reminders come up to a minute late: {error}"))
            .ok();
        let this = Rc::new_cyclic(|me| Self {
            planner: RefCell::new(Err("the planner is still being read".into())),
            timer,
            pending: RefCell::default(),
            sending: Cell::new(0),
            shown: RefCell::default(),
            untold: RefCell::default(),
            retries: Cell::new(0),
            open: Box::new(open),
            changed: Box::new(changed),
            me: me.clone(),
        });
        if let Some(timer) = &this.timer {
            let me = this.me.clone();
            glib_unix::unix_fd_add_local(
                timer.0.as_raw_fd(),
                glib::IOCondition::IN,
                move |_, _| {
                    let Some(this) = me.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    // Due, or the clock was set: either way, look again.
                    this.timer.iter().for_each(Timer::clear);
                    this.check();
                    glib::ControlFlow::Continue
                },
            );
        }
        let (loaded, planner) = async_channel::bounded(1);
        let (failed, failures) = async_channel::unbounded();
        std::thread::spawn(move || {
            let _ = loaded.send_blocking(Planner::open(&rn::dirs::data(), failed));
        });
        let me = this.me.clone();
        glib::spawn_future_local(async move {
            if let (Ok(planner), Some(this)) = (planner.recv().await, me.upgrade()) {
                if let Err(error) = &planner {
                    this.tell(format!("There are no reminders: {error}"));
                }
                let _ = this.planner.replace(planner);
                this.check();
                (this.changed)();
            }
            while let (Ok(error), Some(this)) = (failures.recv().await, me.upgrade()) {
                this.tell(format!(
                    "Changes are not stored yet, rn keeps trying: {error}"
                ));
                this.check();
            }
        });
        this
    }

    /// Waits for the changes so far to be stored; later ones are refused. The
    /// error says why some are lost.
    pub fn close(&self) -> Result<(), String> {
        self.note_shown();
        let planner = self.planner.replace(Err("rn is closing".into()));
        planner.map_or(Ok(()), Planner::close)
    }

    /// Changes the planner, and sets the timer for what is due next then. The
    /// error says why there is no planner.
    pub fn change<T>(&self, change: impl FnOnce(&mut Planner) -> T) -> Result<T, String> {
        let changed = match &mut *self.planner.borrow_mut() {
            Ok(planner) => change(planner),
            Err(error) => return Err(error.clone()),
        };
        self.check();
        (self.changed)();
        Ok(changed)
    }

    /// Looks something up in the planner.
    pub fn read<T>(&self, read: impl FnOnce(&Planner) -> T) -> Result<T, String> {
        match &*self.planner.borrow() {
            Ok(planner) => Ok(read(planner)),
            Err(error) => Err(error.clone()),
        }
    }

    fn tell(&self, error: String) {
        eprintln!("rn: planner: {error}");
        self.untold.replace(Some(error));
    }

    /// Shows what is due, and sets the timer for the next one.
    pub fn check(&self) {
        if let Some(error) = self.untold.take() {
            let notice = Notice {
                summary: "Planner".into(),
                body: glib::markup_escape_text(&error).into(),
                actions: &[],
            };
            self.show(notice, Vec::new(), Some(error));
        }
        let mut notices = Vec::new();
        if let Ok(planner) = &*self.planner.borrow() {
            let now = now();
            let mut due = planner.due(now);
            due.retain(|due| !self.pending.borrow().contains(&due.id));
            let found = |due: &Due| planner.get(due.id).map(|item| (*due, item));
            let (late, on_time): (Vec<Due>, Vec<Due>) =
                due.into_iter().partition(|due| now - due.at >= LATE);
            let late: Vec<(Due, &Item)> = late.iter().filter_map(found).collect();
            if let [(due, item)] = late[..] {
                notices.push((one(planner, item, &missed(&due, item)), vec![due]));
            } else if !late.is_empty() {
                let about = late.iter().map(|(due, _)| *due).collect();
                notices.push((several(&late), about));
            }
            // The others follow once these are noted.
            let room = AT_ONCE.saturating_sub(self.sending.get() + notices.len());
            for (due, item) in on_time.iter().filter_map(found).take(room) {
                let time = item.time.map(|time| time.format("%H:%M").to_string());
                notices.push((one(planner, item, &time.unwrap_or_default()), vec![due]));
            }
            if let Some(timer) = &self.timer {
                timer.set(planner.next_due(now));
            }
        }
        for (notice, about) in notices {
            self.show(notice, about, None);
        }
    }

    /// Shows `notice`, then waits for its answer. `error` is told again when
    /// that fails.
    fn show(&self, notice: Notice, about: Vec<Due>, error: Option<String>) {
        let ids: Vec<i64> = about.iter().map(|due| due.id).collect();
        self.pending.borrow_mut().extend(&ids);
        self.sending.set(self.sending.get() + 1);
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            let answer = notice.send().await;
            let shown = answer.is_some() || notice.send_plain().await;
            let Some(this) = me.upgrade() else { return };
            this.sending.set(this.sending.get() - 1);
            if !shown {
                this.pending.borrow_mut().retain(|id| !ids.contains(id));
                if this.untold.borrow().is_none() {
                    this.untold.replace(error);
                }
                return this.retry();
            }
            this.retries.set(0);
            this.gather(&about);
            // It can be up for days.
            drop(this);
            let Some(answer) = answer else { return };
            let answer = answer.read_line_utf8_future(glib::Priority::DEFAULT).await;
            if let (Ok(Some(answer)), Some(this), Some(due)) = (answer, me.upgrade(), about.first())
            {
                this.note_shown();
                this.answered(&answer, due, about.len() > 1);
            }
        });
    }

    /// `about` is up: to be noted soon, with what comes up meanwhile.
    fn gather(&self, about: &[Due]) {
        if self.shown.borrow().is_empty() {
            let me = self.me.clone();
            glib::timeout_add_local_once(GATHER, move || {
                if let Some(this) = me.upgrade() {
                    this.note_shown();
                }
            });
        }
        self.shown.borrow_mut().extend(about);
    }

    /// Notes what is up, which is not due again then.
    fn note_shown(&self) {
        let shown = self.shown.take();
        if shown.is_empty() {
            return;
        }
        let ids: HashSet<i64> = shown.iter().map(|due| due.id).collect();
        self.pending.borrow_mut().retain(|id| !ids.contains(id));
        let _ = self.change(|planner| shown.iter().for_each(|due| planner.shown(*due)));
    }

    fn retry(&self) {
        let tried = self.retries.get();
        if tried == RETRIES {
            return;
        }
        self.retries.set(tried + 1);
        let me = self.me.clone();
        glib::timeout_add_local_once(Duration::from_secs(2 << tried), move || {
            if let Some(this) = me.upgrade() {
                this.check();
            }
        });
    }

    fn answered(&self, answer: &str, due: &Due, several: bool) {
        if answer == "default" {
            (self.open)(if several {
                rn::calendar::today()
            } else {
                due.day
            });
        } else if !self.read(|p| p.still_due(due)).unwrap_or(false) {
            // Its item was planned anew since, ticked off or deleted.
        } else if answer == "done" {
            let _ = self.change(|planner| planner.set_done(due.id, due.day, true));
        } else if let Some(minutes) = answer.strip_prefix("snooze-").and_then(|m| m.parse().ok()) {
            let (minutes, now): (i64, i64) = (minutes, now());
            let last = |p: &Planner| p.get(due.id).is_some_and(|i| i.can_snooze(due.day, now));
            if self.read(last).unwrap_or(false) {
                let _ = self.change(|planner| planner.snooze(due.id, now + 60 * minutes));
            }
        }
    }
}

/// `Missed at 14:30`, with the day unless it is today.
fn missed(due: &Due, item: &Item) -> String {
    let time = item.time.unwrap_or_default().format("%H:%M");
    if due.day == rn::calendar::today() {
        format!("Missed at {time}")
    } else {
        format!("Missed on {} at {time}", due.day.format("%a %-d %b"))
    }
}

fn short(text: &str) -> Cow<'_, str> {
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]).into(),
        None => text.into(),
    }
}

fn one(planner: &Planner, item: &Item, when: &str) -> Notice {
    let mut body = when.to_string();
    let details = planner.texts().of(item).unwrap_or_default();
    for line in details.lines().take(LISTED) {
        body.push('\n');
        body.push_str(&glib::markup_escape_text(&plain(&short(line))));
    }
    Notice {
        summary: short(&item.title).into(),
        body,
        actions: ONE,
    }
}

fn several(late: &[(Due, &Item)]) -> Notice {
    let mut lines: Vec<String> = late
        .iter()
        .take(LISTED)
        .map(|(due, item)| {
            let time = item.time.unwrap_or_default().format("%H:%M");
            let title = glib::markup_escape_text(&short(&item.title));
            format!("{} {time}  {title}", due.day.format("%a %-d %b"))
        })
        .collect();
    if late.len() > LISTED {
        lines.push(format!("and {} more", late.len() - LISTED));
    }
    Notice {
        summary: format!("{} missed reminders", late.len()),
        body: lines.join("\n"),
        actions: SEVERAL,
    }
}

impl Notice {
    /// Has `notify-send` show it: where the answer will be, once it is up.
    async fn send(&self) -> Option<gio::DataInputStream> {
        let mut args = vec!["--print-id"];
        args.extend(self.actions);
        let output = self.run(&args)?.stdout_pipe()?;
        let output = gio::DataInputStream::new(&output);
        let id = output.read_line_utf8_future(glib::Priority::DEFAULT).await;
        // It prints an id of 0 too, when nothing shows notifications yet.
        let id: u32 = id.ok()??.trim().parse().ok()?;
        (id != 0).then_some(output)
    }

    /// Without actions, for a `notify-send` that has none; whether it is up.
    async fn send_plain(&self) -> bool {
        match self.run(&[]) {
            Some(process) => process.wait_check_future().await.is_ok(),
            None => false,
        }
    }

    fn run(&self, options: &[&str]) -> Option<gio::Subprocess> {
        let icon = rn::icons::notify_option();
        let mut argv = vec!["notify-send", "--app-name=rn", &icon];
        argv.push("--urgency=critical");
        argv.extend(options);
        argv.extend(["--", &self.summary, &self.body]);
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        gio::Subprocess::newv(&argv, flags)
            .inspect_err(|error| eprintln!("rn: cannot run notify-send: {error}"))
            .ok()
    }
}

/// A timer on the wall clock, which goes on during suspend and ends early
/// when the clock is set.
struct Timer(OwnedFd);

impl Timer {
    fn new() -> std::io::Result<Self> {
        let flags = libc::TFD_NONBLOCK | libc::TFD_CLOEXEC;
        // SAFETY: a new descriptor, owned by nothing else.
        unsafe {
            match libc::timerfd_create(libc::CLOCK_REALTIME, flags) {
                -1 => Err(std::io::Error::last_os_error()),
                fd => Ok(Self(OwnedFd::from_raw_fd(fd))),
            }
        }
    }

    /// Ends at `at`, in unix seconds; never without.
    fn set(&self, at: Option<i64>) {
        let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
        // SAFETY: all zeros is a timer that is off, and both outlive the call.
        unsafe {
            let mut timer: libc::itimerspec = std::mem::zeroed();
            timer.it_value.tv_sec = at.map_or(0, |at| at.max(1)) as libc::time_t;
            libc::timerfd_settime(self.0.as_raw_fd(), flags, &timer, std::ptr::null_mut());
        }
    }

    /// Takes note of its end, which could else be seen again.
    fn clear(&self) {
        let mut count = [0u8; 8];
        // SAFETY: the buffer is as large as said.
        unsafe { libc::read(self.0.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
    }
}

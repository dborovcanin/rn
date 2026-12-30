//! Shows reminders when they are due, as desktop notifications. One timer is
//! set for the next of them, and none runs without one. A reminder counts as
//! shown once the notification service has it: at login the daemon can be up
//! before that service, and what fails is tried again.

use gtk4::{gio, glib};
use rn::clipboard::now;
use rn::planner::{Due, Item, Planner};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// What could not be shown is tried again after 2, 4, 8, 16 and 32 seconds,
/// then every minute with the launcher's tick.
const RETRIES: u32 = 5;

pub struct Reminders {
    /// Else why there is none.
    planner: RefCell<Result<Planner, String>>,
    timer: Option<Timer>,
    /// The items in a notification that is not up yet.
    pending: RefCell<HashSet<i64>>,
    /// An error to tell the user of.
    untold: RefCell<Option<String>>,
    retries: Cell<u32>,
    me: Weak<Self>,
}

struct Notice {
    summary: String,
    /// Markup.
    body: String,
}

impl Reminders {
    /// Reads the planner in the background, then shows what is due.
    pub fn start() -> Rc<Self> {
        let timer = Timer::new()
            .inspect_err(|error| eprintln!("rn: reminders come up to a minute late: {error}"))
            .ok();
        let this = Rc::new_cyclic(|me| Self {
            planner: RefCell::new(Err("the planner is still being read".into())),
            timer,
            pending: RefCell::default(),
            untold: RefCell::default(),
            retries: Cell::new(0),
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
            }
            while let (Ok(error), Some(this)) = (failures.recv().await, me.upgrade()) {
                this.tell(format!("A change could not be stored: {error}"));
                this.check();
            }
        });
        this
    }

    /// Waits for the changes so far to be stored; later ones are refused.
    pub fn close(&self) {
        let _ = self.planner.replace(Err("rn is closing".into()));
    }

    /// Changes the planner, and sets the timer for what is due next then. The
    /// error says why there is no planner.
    pub fn change<T>(&self, change: impl FnOnce(&mut Planner) -> T) -> Result<T, String> {
        let changed = match &mut *self.planner.borrow_mut() {
            Ok(planner) => change(planner),
            Err(error) => return Err(error.clone()),
        };
        self.check();
        Ok(changed)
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
            };
            self.show(notice, Vec::new(), Some(error));
        }
        let mut notices = Vec::new();
        if let Ok(planner) = &*self.planner.borrow() {
            let now = now();
            let mut due = planner.due(now);
            due.retain(|due| !self.pending.borrow().contains(&due.id));
            for due in due {
                if let Some(item) = planner.get(due.id) {
                    notices.push((one(item), vec![due]));
                }
            }
            if let Some(timer) = &self.timer {
                timer.set(planner.next_due(now));
            }
        }
        for (notice, about) in notices {
            self.show(notice, about, None);
        }
    }

    /// Shows `notice`. `error` is told again when that fails.
    fn show(&self, notice: Notice, about: Vec<Due>, error: Option<String>) {
        let ids: Vec<i64> = about.iter().map(|due| due.id).collect();
        self.pending.borrow_mut().extend(&ids);
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            let shown = notice.send().await;
            let Some(this) = me.upgrade() else { return };
            this.pending.borrow_mut().retain(|id| !ids.contains(id));
            if !shown {
                if this.untold.borrow().is_none() {
                    this.untold.replace(error);
                }
                return this.retry();
            }
            this.retries.set(0);
            let shown = |planner: &mut Planner| about.iter().for_each(|due| planner.shown(*due));
            let _ = this.change(shown);
        });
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
}

fn one(item: &Item) -> Notice {
    let time = item.time.unwrap_or_default().format("%H:%M");
    let details = glib::markup_escape_text(&item.details);
    Notice {
        summary: item.title.clone(),
        body: format!("{time}\n{details}").trim_end().into(),
    }
}

impl Notice {
    /// Has `notify-send` show it; whether it did.
    async fn send(&self) -> bool {
        let argv = [
            "notify-send",
            "--app-name=rn",
            "--icon=rn",
            "--urgency=critical",
            "--",
            &self.summary,
            &self.body,
        ];
        let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
        match gio::Subprocess::newv(&argv.map(OsStr::new), flags) {
            Ok(process) => process.wait_check_future().await.is_ok(),
            Err(error) => {
                eprintln!("rn: cannot run notify-send: {error}");
                false
            }
        }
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

use super::Answer;

fn parse(query: &str) -> Option<[u8; 3]> {
    if let Some(hex) = query.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => Some([8, 4, 0].map(|shift| (((n >> shift) & 15u32) * 17) as u8)),
            6 => Some([(n >> 16) as u8, (n >> 8) as u8, n as u8]),
            _ => None,
        };
    }
    let (kind, args) = query.strip_suffix(')')?.split_once('(')?;
    let mut values = args.split(',').map(str::trim);
    let (a, b, c) = (values.next()?, values.next()?, values.next()?);
    if values.next().is_some() {
        return None;
    }
    if kind.eq_ignore_ascii_case("rgb") {
        return Some([a.parse().ok()?, b.parse().ok()?, c.parse().ok()?]);
    }
    if !kind.eq_ignore_ascii_case("hsl") {
        return None;
    }
    let h = a.parse::<f64>().ok()?.rem_euclid(360.) / 30.;
    let percent = |s: &str| {
        let v = s.strip_suffix('%')?.parse::<f64>().ok()?;
        (0.0..=100.).contains(&v).then_some(v / 100.)
    };
    let (s, l) = (percent(b)?, percent(c)?);
    if !h.is_finite() {
        return None;
    }
    let amplitude = s * l.min(1. - l);
    Some([0., 8., 4.].map(|n| {
        let k = (n + h) % 12.;
        ((l - amplitude * (k - 3.).min(9. - k).clamp(-1., 1.)) * 255.).round() as u8
    }))
}

pub(super) fn answers(query: &str) -> Option<Vec<Answer>> {
    let [r, g, b] = parse(query)?;
    let [x, y, z] = [r, g, b].map(|v| f64::from(v) / 255.);
    let max = x.max(y).max(z);
    let min = x.min(y).min(z);
    let delta = max - min;
    let light = (max + min) / 2.;
    let (h, s) = if delta == 0. {
        (0., 0.)
    } else {
        let sector = if max == x {
            (y - z) / delta
        } else if max == y {
            (z - x) / delta + 2.
        } else {
            (x - y) / delta + 4.
        };
        (
            sector.rem_euclid(6.) * 60.,
            delta / (1. - (2. * light - 1.).abs()),
        )
    };
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    let rgb = format!("rgb({r}, {g}, {b})");
    let hsl = format!(
        "hsl({}, {:.0}%, {:.0}%)",
        h.round() as u32 % 360,
        s * 100.,
        light * 100.
    );
    let mut formats = [("HEX", hex), ("RGB", rgb), ("HSL", hsl)];
    if query.starts_with('#') {
        formats.rotate_left(1);
    }
    Some(
        formats
            .into_iter()
            .map(|(label, title)| Answer {
                swatch: Some([r, g, b]),
                copy: title.clone(),
                title,
                subtitle: label.into(),
                expression: query.into(),
                labels: super::LABELS,
                copy_alt: String::new(),
                error: false,
            })
            .collect(),
    )
}

#[test]
fn converts_css_colors() {
    for q in ["#f00", "#FF0000", "rgb(255,0,0)", "hsl(0, 100%, 50%)"] {
        assert_eq!(parse(q), Some([255, 0, 0]));
    }
    for q in ["#ggg", "rgb(256,0,0)", "hsl(NaN,0%,0%)", "#1"] {
        assert_eq!(parse(q), None);
    }
    assert_eq!(answers("#ff5733").unwrap()[1].title, "hsl(11, 100%, 60%)");
    assert_eq!(answers("#000").unwrap()[1].title, "hsl(0, 0%, 0%)");
}

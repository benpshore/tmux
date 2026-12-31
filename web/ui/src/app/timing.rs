//! Never turn a local observation into a claimed send time.
use super::*;
use js_sys::Date;

pub(super) fn observed() -> String {
    let now = Date::new_0();
    format!("Seen {:02}:{:02}", now.get_hours(), now.get_minutes())
}

// Only trust a clock attached to the app's completion line.
pub(super) fn stamp(text: &str) -> Option<String> {
    let line = text.lines().next_back()?.trim();
    let (prefix, t) = line.strip_prefix("Worked for ")?.rsplit_once(" · ")?;
    if prefix.is_empty() {
        return None;
    }
    let clock = t
        .strip_suffix(" AM")
        .or_else(|| t.strip_suffix(" PM"))
        .unwrap_or(t);
    let (hour, minute) = clock.split_once(':')?;
    (hour.len() <= 2
        && minute.len() == 2
        && hour.parse::<u8>().ok()? < 24
        && minute.parse::<u8>().ok()? < 60)
        .then(|| t.to_owned())
}

pub(super) fn refresh() {
    let next = state(|s| {
        let busy = s
            .online
            .then_some(s.pane.as_ref())
            .flatten()
            .filter(|p| !p.dead)
            .and_then(|p| messages::activity(&p.name, &s.frame.text));
        if s.activity == busy {
            return None;
        }
        if busy.is_none() {
            s.started = None;
        }
        s.activity = busy;
        Some(())
    });
    if next.is_some() {
        tick();
    }
}

pub(super) fn tick() {
    let next = state(|s| {
        let (label, time) = s.activity.as_ref()?;
        let now = Date::now();
        let start = *s.started.get_or_insert(now);
        let since = ((now - start) / 1000.) as u64;
        let seconds = time.unwrap_or(since);
        let duration = match seconds {
            0..60 => format!("{seconds}s"),
            60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
            _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
        };
        let prefix = if time.is_none() { "seen " } else { "" };
        Some(format!("{label} · {prefix}{duration}"))
    });
    let status = el("activity");
    if status.text_content().as_deref() != Some(next.as_deref().unwrap_or("")) {
        status.set_text_content(next.as_deref());
    }
    status.set_hidden(next.is_none());
}

pub(super) fn start() {
    let timer = Closure::<dyn Fn()>::new(|| {
        if !doc().hidden() && state(|s| matches!(s.activity, Some((_, None)))) {
            tick()
        }
    })
    .into_js_value();
    let _ = window()
        .set_interval_with_callback_and_timeout_and_arguments_0(timer.unchecked_ref(), 1000);
}

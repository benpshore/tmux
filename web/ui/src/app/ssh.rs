//! Only Connect initiates a connection. Selecting an alias just fills the host field.
use super::*;
use web_sys::HtmlInputElement;

fn host() -> HtmlInputElement {
    el("host").unchecked_into()
}

pub(super) fn update(disabled: bool) {
    set_disabled("connect", disabled || host().value().trim().is_empty());
}

pub(super) fn toggle(open: bool) {
    el("sshPanel").set_hidden(!open);
    attr_bool("ssh", "aria-expanded", open);
    el("hosts").set_text_content(None);
    if !open {
        return;
    }
    let _ = editor().blur();
    state(|s| s.ctrl = false);
    controls();
    spawn_local(async {
        let Ok(data) = request::<Value>("ssh", None).await else {
            return;
        };
        let Some(hosts) = data["hosts"].as_array() else {
            return;
        };
        if el("sshPanel").hidden() {
            return;
        }
        let list = el("hosts");
        list.set_text_content(None);
        for alias in hosts.iter().filter_map(Value::as_str) {
            let b = doc().create_element("button").unwrap();
            b.set_text_content(Some(alias));
            let _ = b.set_attribute("data-host", alias);
            let _ = list.append_child(&b);
        }
    });
}

pub(super) fn choose(alias: &str) {
    host().set_value(alias);
    controls();
}

pub(super) fn connect() {
    let destination = host().value();
    if destination.trim().is_empty() || el("sshPanel").hidden() {
        return;
    }
    let _ = host().blur();
    panel("tools", "shortcuts", false);
    post("ssh".into(), json!({"host": destination.trim()}));
}

pub(super) fn start() {
    on(&host(), "input", |_| controls());
}

//! Staged attachments. Uploading never sends keystrokes or changes a draft.
#[cfg(target_arch = "wasm32")]
pub use browser::{clear, start};

pub(crate) fn path_argument(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    Some(
        if path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.+,@%=:".contains(&b))
        {
            path.to_owned()
        } else {
            format!("'{}'", path.replace('\'', "'\\''"))
        },
    )
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::path_argument;
    use serde::Deserialize;
    use std::cell::{Cell, RefCell};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{
        AbortController, DataTransfer, DragEvent, Event, EventTarget, File, FileList, FormData,
        Headers, HtmlButtonElement, HtmlElement, HtmlIFrameElement, HtmlInputElement,
        KeyboardEvent, RequestInit, RequestRedirect, Response,
    };

    enum Status {
        Queued(File),
        Uploading(AbortController),
        Ready(String),
        Error(&'static str),
    }

    struct Chip {
        id: u64,
        name: String,
        status: Status,
    }

    thread_local! {
        static CHIPS: RefCell<Vec<Chip>> = const { RefCell::new(Vec::new()) };
        // Never recycle IDs after removal, insertion or switching panes.
        static NEXT: Cell<u64> = const { Cell::new(0) };
    }

    fn element(id: &str) -> HtmlElement {
        web_sys::window()
            .unwrap()
            .document()
            .unwrap()
            .get_element_by_id(id)
            .unwrap()
            .unchecked_into()
    }

    pub fn start(on_insert: fn(String)) {
        let picker: HtmlInputElement = element("picker").unchecked_into();
        let change = Closure::<dyn Fn()>::new(move || {
            let input: HtmlInputElement = element("picker").unchecked_into();
            let Some(files) = input.files() else { return };
            stage(&files);
            input.set_value(""); // Allow picking the same file again.
        });
        enable_drops();
        picker.set_onchange(Some(change.into_js_value().unchecked_ref()));

        let key = Closure::<dyn Fn(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            if matches!(event.key().as_str(), "Enter" | " ") {
                event.prevent_default();
                if !event.repeat() && !picker.disabled() {
                    picker.click();
                }
            }
        });
        element("attach").set_onkeydown(Some(key.into_js_value().unchecked_ref()));

        let click = Closure::<dyn Fn(Event)>::new(move |event: Event| {
            let Some(button) = event
                .target()
                .and_then(|t| t.dyn_into::<HtmlButtonElement>().ok())
            else {
                return;
            };
            if button.value() == "insert" {
                let paths = CHIPS.with_borrow(|items| {
                    items
                        .iter()
                        .map(|item| match &item.status {
                            Status::Ready(path) => Some(path.as_str()),
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()
                        .map(|paths| paths.join(" "))
                });
                if let Some(paths) = paths.filter(|p| !p.is_empty()) {
                    clear();
                    on_insert(paths);
                }
            } else if let Ok(id) = button.value().parse() {
                remove(Some(id));
            }
        });
        element("attachments").set_onclick(Some(click.into_js_value().unchecked_ref()));
    }

    fn stage(files: &FileList) {
        CHIPS.with_borrow_mut(|items| {
            for i in 0..files.length() {
                let Some(file) = files.item(i) else { continue };
                items.push(Chip {
                    id: NEXT.with(|next| next.replace(next.get() + 1)),
                    name: file.name(),
                    status: if file.size() > 64. * 1024. * 1024. {
                        Status::Error("Over 64 MiB")
                    } else {
                        Status::Queued(file)
                    },
                });
            }
        });
        refresh();
    }

    // Browsers restrict access to the files themselves until the drop event.
    fn has_files(data: &DataTransfer) -> bool {
        if data.types().includes(&JsValue::from_str("Files"), 0)
            || data.files().is_some_and(|files| files.length() > 0)
        {
            return true;
        }
        let items = data.items();
        (0..items.length()).any(|i| items.get(i).is_some_and(|item| item.kind() == "file"))
    }

    fn watch_drops(target: &EventTarget, handler: &JsValue) {
        for event in ["dragenter", "dragover", "dragleave", "dragend", "drop"] {
            target
                .add_event_listener_with_callback_and_bool(event, handler.unchecked_ref(), true)
                .unwrap();
        }
    }

    fn enable_drops() {
        // Moving between descendants generates nested enters and leaves.
        let depth = Cell::new(0u32);
        let app = element("app");
        let handler = Closure::<dyn Fn(DragEvent)>::new(move |event: DragEvent| {
            let kind = event.type_();
            match kind.as_str() {
                "dragleave" => depth.set(depth.get().saturating_sub(1)),
                "dragend" | "drop" => depth.set(0),
                _ => {}
            }
            if matches!(kind.as_str(), "dragleave" | "dragend" | "drop") && depth.get() == 0 {
                let _ = app.class_list().remove_1("dragging");
            }
            if matches!(kind.as_str(), "dragleave" | "dragend") {
                return;
            }
            let Some(data) = event.data_transfer().filter(has_files) else {
                return; // Keep native text drops and selection moves in the composer.
            };
            event.prevent_default();
            event.stop_propagation();
            if kind == "drop" {
                if let Some(files) = data.files() {
                    stage(&files);
                }
            } else {
                if kind == "dragenter" {
                    depth.set(depth.get().saturating_add(1));
                }
                data.set_drop_effect("copy");
                let _ = app.class_list().add_1("dragging");
            }
        })
        .into_js_value();
        watch_drops(&web_sys::window().unwrap(), &handler);

        // Drag events inside the optional terminal frame don't bubble to us.
        let frame: HtmlIFrameElement = element("gpu").unchecked_into();
        let load = Closure::<dyn Fn()>::new(move || {
            if let Some(doc) = frame.content_document() {
                watch_drops(&doc, &handler);
            }
        });
        element("gpu")
            .add_event_listener_with_callback("load", load.into_js_value().unchecked_ref())
            .unwrap();
    }

    pub fn clear() {
        remove(None);
    }

    fn remove(id: Option<u64>) {
        CHIPS.with_borrow_mut(|items| {
            items.retain(|item| {
                if id.is_some_and(|id| id != item.id) {
                    return true;
                }
                if let Status::Uploading(controller) = &item.status {
                    controller.abort();
                }
                false
            })
        });
        refresh();
    }

    // Keep multipart requests bounded and files in the browser's File objects.
    fn refresh() {
        CHIPS.with_borrow_mut(|items| {
            let mut active = items
                .iter()
                .filter(|i| matches!(i.status, Status::Uploading(_)))
                .count();
            for item in items.iter_mut() {
                if active >= 2 {
                    break;
                }
                let Status::Queued(file) = &item.status else {
                    continue;
                };
                let Ok(controller) = AbortController::new() else {
                    item.status = Status::Error("Upload unavailable");
                    continue;
                };
                let file = file.clone();
                let id = item.id;
                item.status = Status::Uploading(controller.clone());
                active += 1;
                spawn_local(async move {
                    let result = post(file, controller).await;
                    let present = CHIPS.with_borrow_mut(|items| {
                        let Some(chip) = items.iter_mut().find(|chip| chip.id == id) else {
                            return false;
                        };
                        chip.status = match result {
                            Ok(saved) => match path_argument(&saved.path) {
                                Some(path) => {
                                    chip.name = saved.name;
                                    Status::Ready(path)
                                }
                                None => Status::Error("Invalid path"),
                            },
                            Err(_) => Status::Error("Upload failed"),
                        };
                        true
                    });
                    if present {
                        refresh();
                    }
                });
            }
            render(items);
        });
    }

    #[derive(Deserialize)]
    struct Saved {
        path: String,
        name: String,
    }

    async fn post(file: File, controller: AbortController) -> Result<Saved, JsValue> {
        let body = FormData::new()?;
        body.append_with_blob_and_filename("file", &file, &file.name())?;
        let headers = Headers::new()?;
        headers.set("X-Tmux-Request", "1")?;
        let request = RequestInit::new();
        request.set_method("POST");
        request.set_redirect(RequestRedirect::Error);
        request.set_signal(Some(&controller.signal()));
        request.set_headers_headers(&headers);
        request.set_body_opt_form_data(Some(&body));
        let window = web_sys::window().unwrap();
        let response: Response =
            JsFuture::from(window.fetch_with_str_and_init("/api/files", &request))
                .await?
                .dyn_into()?;
        if !response.ok() {
            return Err(JsValue::NULL);
        }
        let body = JsFuture::from(response.text()?)
            .await?
            .as_string()
            .ok_or(JsValue::NULL)?;
        serde_json::from_str(&body).map_err(|_| JsValue::NULL)
    }

    fn render(items: &[Chip]) {
        let row = element("attachments");
        row.set_hidden(items.is_empty());
        row.set_text_content(None);
        if items.is_empty() {
            return;
        }
        let button = |class: &str, value: &str, text: &str| {
            let b: HtmlButtonElement = row
                .owner_document()
                .unwrap()
                .create_element("button")
                .unwrap()
                .unchecked_into();
            b.set_type("button");
            b.set_class_name(class);
            b.set_value(value);
            b.set_text_content(Some(text));
            row.append_child(&b).unwrap();
            b
        };
        let label = if items.len() == 1 {
            "Insert path"
        } else {
            "Insert paths"
        };
        button("insert", "insert", label)
            .set_disabled(!items.iter().all(|i| matches!(i.status, Status::Ready(_))));
        for item in items {
            let state = match item.status {
                Status::Queued(_) => "Queued",
                Status::Uploading(_) => "Uploading…",
                Status::Ready(_) => "Ready",
                Status::Error(reason) => reason,
            };
            let text = format!("× {state} · {}", item.name);
            let chip = button("attachment", &item.id.to_string(), &text);
            let _ = chip.set_attribute("aria-label", &format!("Remove {}. {state}", item.name));
            chip.set_title(&text);
        }
    }
}

#[test]
fn only_absolute_single_line_paths_are_inserted_and_quoted() {
    assert_eq!(path_argument("/safe/a-b_2.txt").unwrap(), "/safe/a-b_2.txt");
    assert_eq!(path_argument("/a b/c'd").unwrap(), "'/a b/c'\\''d'");
    assert_eq!(
        path_argument("/tmp/$(echo $USER);*").unwrap(),
        "'/tmp/$(echo $USER);*'"
    );
    for path in [
        "",
        "../relative",
        "file:///tmp/private",
        "/tmp/line\nmore",
        "/tmp/\r",
        "/tmp/\0",
    ] {
        assert!(path_argument(path).is_none());
    }
}

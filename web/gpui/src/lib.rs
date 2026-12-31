use gpui::{
    AsyncApp, Context, Entity, Pixels, ScrollHandle, SharedString, Size, Window, div, prelude::*,
    px, rgb,
};
use std::{borrow::Cow, cell::OnceCell};
use wasm_bindgen::prelude::*;

thread_local! {
    static VIEW: OnceCell<(AsyncApp, Entity<Transcript>)> = const { OnceCell::new() };
}

#[derive(Default)]
struct Transcript {
    text: SharedString,
    scroll: ScrollHandle,
    viewport: Size<Pixels>,
}

impl Transcript {
    fn follow_if_at_end(&self) {
        if self.scroll.max_offset().y + self.scroll.offset().y <= px(2.) {
            self.scroll.scroll_to_bottom();
        }
    }
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The parent resizes the frame as the phone keyboard opens and closes.
        if self.viewport != window.viewport_size() {
            self.follow_if_at_end();
            self.viewport = window.viewport_size();
        }
        div()
            .id("transcript")
            .size_full()
            .bg(rgb(0x111419))
            .text_color(rgb(0xd6dce3))
            .font_family("JetBrains Mono")
            .text_size(px(13.))
            .line_height(px(18.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().w_full().p(px(10.)).child(self.text.clone()))
    }
}

/// The browser backend initializes its GPU asynchronously, then opens one canvas.
#[wasm_bindgen]
pub fn start() {
    gpui_platform::web_init();
    gpui_platform::single_threaded_web().run(|cx| {
        let mono = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(mono.as_slice())])
            .expect("load transcript font");
        cx.open_window(Default::default(), |_, cx| {
            let view = cx.new(|_| Transcript::default());
            VIEW.with(|slot| {
                let _ = slot.set((cx.to_async(), view.clone()));
            });
            view
        })
        .detach_and_log_err(cx);
    });
}

#[wasm_bindgen]
pub fn ready() -> bool {
    VIEW.with(|slot| slot.get().is_some())
}

/// Keep the reader's position while they scroll back through earlier output.
#[wasm_bindgen]
pub fn render(text: &str, jump_to_end: bool) {
    VIEW.with(|slot| {
        let Some((app, view)) = slot.get() else {
            return;
        };
        app.update(|cx| {
            view.update(cx, |state, cx| {
                if !jump_to_end && state.text.as_ref() == text {
                    return;
                }
                if jump_to_end {
                    state.scroll.scroll_to_bottom();
                } else {
                    state.follow_if_at_end();
                }
                state.text = text.to_owned().into();
                cx.notify();
            });
        });
    });
}

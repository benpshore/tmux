use gpui::{
    AsyncApp, Context, Entity, FontFeatures, Pixels, ScrollHandle, SharedString, Size, Window, div,
    prelude::*, px, rgb,
};
use std::{borrow::Cow, cell::OnceCell};

mod frame;

thread_local! {
    static VIEW: OnceCell<(AsyncApp, Entity<Transcript>)> = const { OnceCell::new() };
}

#[derive(Default)]
struct Transcript {
    text: SharedString,
    font_size: f32,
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
            .flex()
            .items_start()
            .bg(rgb(0x000000))
            .text_color(rgb(0xd6dce3))
            .font_family("JetBrains Mono")
            .font_features(FontFeatures::disable_ligatures())
            .text_size(px(self.font_size))
            .line_height(px((self.font_size * 1.35).round()))
            .whitespace_nowrap()
            .overflow_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.scroll)
            // Keep the widest terminal row at its intrinsic width for horizontal swipes.
            .child(div().flex_none().p(px(4.)).child(self.text.clone()))
    }
}

/// The browser backend initializes its GPU asynchronously, then opens one canvas.
fn start() {
    gpui_platform::web_init();
    gpui_platform::single_threaded_web().run(|cx| {
        let mono = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(mono.as_slice())])
            .expect("load transcript font");
        cx.open_window(Default::default(), |_, cx| {
            let view = cx.new(|_| Transcript {
                font_size: 13.,
                ..Default::default()
            });
            VIEW.with(|slot| {
                let _ = slot.set((cx.to_async(), view.clone()));
            });
            // Let GPUI finish this update before the parent sends the first frame.
            wasm_bindgen_futures::spawn_local(async { frame::ready() });
            view
        })
        .detach_and_log_err(cx);
    });
}

/// Keep the reader's position while they scroll back through earlier output.
fn render(text: &str, jump_to_end: bool, font_size: f32) {
    VIEW.with(|slot| {
        let Some((app, view)) = slot.get() else {
            return;
        };
        app.update(|cx| {
            view.update(cx, |state, cx| {
                if !jump_to_end && state.text.as_ref() == text && state.font_size == font_size {
                    return;
                }
                if jump_to_end {
                    state.scroll.set_offset(Default::default());
                    state.scroll.scroll_to_bottom();
                } else {
                    state.follow_if_at_end();
                }
                state.font_size = font_size;
                state.text = text.to_owned().into();
                cx.notify();
            });
        });
    });
}

//! Read mode: the note body rendered as Markdown in the same writing column,
//! with the same prose typography, so switching modes doesn't jump around.

use gpui::prelude::FluentBuilder;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Hsla, Image, ImageFormat, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Rgba, SharedString, StatefulInteractiveElement, Styled, Window,
    div, img, px, rems,
};
use gpui_component::ActiveTheme;
use gpui_component::text::{TextView, TextViewStyle};
use seton_core::logic::math::{
    MathSegment, MathSvgOptions, inline_math_to_unicode, render_display_math_svg,
    split_display_math,
};

use super::SetonShell;
use super::widgets::{kbd, meta, shortcut};
use crate::theme::SetonTheme;

/// A piece of the note as displayed in read mode.
enum Block {
    Markdown(String),
    /// Display math (TeX source, no delimiters).
    Math(String),
}

/// Splits the body into Markdown chunks (inline math turned into Unicode)
/// and display-math blocks.
fn blocks(body: &str) -> Vec<Block> {
    split_display_math(body)
        .into_iter()
        .filter_map(|seg| match seg {
            MathSegment::Markdown(md) if md.trim().is_empty() => None,
            MathSegment::Markdown(md) => Some(Block::Markdown(inline_math_to_unicode(&md))),
            MathSegment::Display(tex) => Some(Block::Math(tex)),
        })
        .collect()
}

fn rgb_u32(color: Hsla) -> u32 {
    let c = Rgba::from(color);
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (ch(c.r) << 16) | (ch(c.g) << 8) | ch(c.b)
}

impl SetonShell {
    pub(super) fn render_preview(
        &mut self,
        t: &SetonTheme,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if body.trim().is_empty() {
            return div()
                .pt(px(4.0))
                .text_size(t.prose_size)
                .text_color(t.faint)
                .child("Nothing to read yet.")
                .into_any_element();
        }

        let prose_size = t.prose_size;
        // Exact column width (TextView wraps list items wrongly when it has
        // to infer its own width).
        let text_w = self.prose_text_width(t, window);
        let style = TextViewStyle {
            paragraph_gap: rems(0.9),
            heading_base_font_size: prose_size,
            highlight_theme: cx.theme().highlight_theme.clone(),
            is_dark: cx.theme().is_dark(),
            ..TextViewStyle::default()
        }
        .heading_font_size(|level, base| match level {
            1 => base * 1.6,
            2 => base * 1.3,
            3 => base * 1.12,
            _ => base,
        });

        let mut column = div()
            .id("preview-scroll")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if ev.click_count >= 2 {
                        this.set_preview(false, window, cx);
                    }
                }),
            )
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .pb(px(24.0))
            .text_size(prose_size)
            .line_height(px(f32::from(prose_size) * 1.7))
            .text_color(t.fg);

        for (ix, block) in blocks(body).into_iter().enumerate() {
            column = column.child(match block {
                // Keyed by width so a resize / rail toggle re-measures text
                // instead of reusing a layout from another width.
                Block::Markdown(md) => TextView::markdown(
                    SharedString::from(format!("preview-md-{ix}-{}", text_w as i32)),
                    md,
                    window,
                    cx,
                )
                .style(style.clone())
                .selectable(true)
                .w(px(text_w))
                .into_any_element(),
                Block::Math(tex) => self.render_display_math(t, tex),
            });
        }

        column
            .child(
                meta(t)
                    .pt(px(8.0))
                    .text_color(t.faint)
                    .child(format!("Double-click to edit · {}", shortcut("E"))),
            )
            .into_any_element()
    }

    /// A centred display equation, rendered once per (TeX, colour) and cached.
    fn render_display_math(&mut self, t: &SetonTheme, tex: String) -> AnyElement {
        let color = rgb_u32(t.fg);
        let key = (tex.clone(), color);
        let size = f32::from(t.prose_size) * 1.15;
        let rendered = self
            .math_cache
            .entry(key)
            .or_insert_with(|| {
                render_display_math_svg(
                    &tex,
                    &MathSvgOptions {
                        font_size_px: size,
                        color_rgb: color,
                    },
                )
                .map(|svg| Arc::new(Image::from_bytes(ImageFormat::Svg, svg)))
                .map_err(|err| err.to_string())
            })
            .clone();

        let frame = div()
            .id(SharedString::from(format!("math-{tex}")))
            .flex()
            .justify_center()
            .w_full()
            .py(px(8.0))
            .overflow_x_scroll();
        match rendered {
            Ok(image) => frame.child(img(image).flex_none()).into_any_element(),
            // Unrenderable TeX: show the source quietly, never break the note.
            Err(err) => frame
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .font_family(t.mono_font.clone())
                                .text_size(t.small_size)
                                .text_color(t.ink_soft)
                                .child(tex),
                        )
                        .child(meta(t).text_color(t.danger).child(err)),
                )
                .into_any_element(),
        }
    }

    /// `Write · Read` switch for the status line.
    pub(super) fn render_mode_switch(&self, t: &SetonTheme, cx: &mut Context<Self>) -> AnyElement {
        let reading = self.preview;
        let seg = |id: &'static str, label: &'static str, active: bool| {
            let hover = t.hover;
            meta(t)
                .id(id)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .when(active, |el| el.bg(t.raised).text_color(t.fg).shadow_sm())
                .when(!active, |el| el.hover(move |s| s.bg(hover)))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .p(px(2.0))
                    .rounded(px(6.0))
                    .bg(t.hover)
                    .child(seg("mode-write", "Write", !reading).on_click(
                        cx.listener(|this, _, window, cx| this.set_preview(false, window, cx)),
                    ))
                    .child(seg("mode-read", "Read", reading).on_click(
                        cx.listener(|this, _, window, cx| this.set_preview(true, window, cx)),
                    )),
            )
            .child(kbd(t, shortcut("E")))
            .into_any_element()
    }
}

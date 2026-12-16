//! The writing column: status line, the prose editor, and the context dock
//! (attached tags / links / images, the composer and its suggestion belt).

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px, relative,
};
use gpui_component::input::Input;
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage};
use seton_core::logic::format::format_history_timestamp;
use seton_core::logic::suggestions::SuggestionKind;

use super::SetonShell;
use super::widgets::{ghost_button, kbd, meta, mod_key, pill, primary_button, shortcut};
use crate::actions::{AttachImage, NewNote, PasteImage};
use crate::theme::SetonTheme;

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.trim_start_matches("www.").to_string()
}

impl SetonShell {
    pub(super) fn render_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let ws = self.workspace.read(cx);
        let draft = ws.draft.read(cx);
        let library = ws.library.read(cx);

        let editing_id = draft.editing_note_id().map(str::to_string);
        let editing_date = editing_id.as_ref().and_then(|id| {
            library
                .recent()
                .iter()
                .find(|n| &n.id == id)
                .map(|n| format_history_timestamp(&n.updated_at))
        });
        let body_empty = draft.body().trim().is_empty();
        let words = draft.body().split_whitespace().count();
        let dirty = draft.is_dirty();
        let saving = draft.is_saving();
        let analysis = draft.request_analysis_after_save();
        let contexts: Vec<DraftCaptureContext> = draft.contexts().to_vec();
        let carried_over = editing_id.is_none() && body_empty && !contexts.is_empty();

        let composer_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let belt = if composer_focused {
            self.suggestion_belt(cx)
        } else {
            Vec::new()
        };
        let active_suggestion = self.draft(cx).read(cx).active_suggestion_index();
        let armed_delete = editing_id.is_some() && self.pending_delete == editing_id;

        // ── status line ─────────────────────────────────────────────────
        let mode_label: AnyElement = match (&editing_id, &editing_date) {
            (Some(_), Some(date)) => div()
                .flex()
                .gap(px(6.0))
                .child(meta(&t).text_color(t.ink_soft).child("Editing"))
                .child(meta(&t).child(format!("· {date}")))
                .into_any_element(),
            (Some(_), None) => meta(&t)
                .text_color(t.ink_soft)
                .child("Editing")
                .into_any_element(),
            (None, _) => meta(&t)
                .text_color(t.ink_soft)
                .child("New note")
                .into_any_element(),
        };

        let status: AnyElement = if saving {
            meta(&t).child("Saving…").into_any_element()
        } else if self.just_saved {
            meta(&t)
                .text_color(t.ok)
                .child("Saved ✓")
                .into_any_element()
        } else if dirty {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().size(px(6.0)).rounded(px(999.0)).bg(t.accent))
                .child(meta(&t).child("Unsaved"))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let rail_toggle = self.render_rail_toggle(window, cx);
        let mode_switch = self.render_mode_switch(&t, cx);
        let top = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.0))
            .px(px(24.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .children(rail_toggle)
                    .child(mode_label)
                    .child(mode_switch)
                    .child(status),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(editing_id.is_some(), |el| {
                        let id = editing_id.clone().unwrap_or_default();
                        el.child(
                            ghost_button(
                                &t,
                                "delete-current",
                                if armed_delete {
                                    "Delete for good?"
                                } else {
                                    "Delete"
                                },
                            )
                            .when(armed_delete, |el| el.bg(t.danger).text_color(t.accent_fg))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.arm_or_delete(id.clone(), cx);
                                },
                            )),
                        )
                    })
                    .child(
                        ghost_button(&t, "new-note", "New")
                            .child(kbd(&t, shortcut("N")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_new(&NewNote, window, cx);
                            })),
                    ),
            );

        // ── prose ───────────────────────────────────────────────────────
        let body = self.draft(cx).read(cx).body().to_string();
        let prose = div()
            .key_context("Editor")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(t.measure)
            .overflow_hidden()
            .font_family(t.prose_font.clone())
            .child(
                div()
                    .absolute()
                    .top(px(28.0))
                    .bottom(px(12.0))
                    .left(px(32.0))
                    .right(px(32.0))
                    .child(if self.preview {
                        self.render_preview(&t, &body, window, cx)
                    } else {
                        Input::new(&self.editor_input)
                            .appearance(false)
                            .h_full()
                            .text_size(t.prose_size)
                            .line_height(relative(1.7))
                            .text_color(t.fg)
                            .p_0()
                            .into_any_element()
                    }),
            );

        // ── context dock ────────────────────────────────────────────────
        let mut images: Vec<AnyElement> = Vec::new();
        let mut chips: Vec<AnyElement> = Vec::new();

        for (ix, ctx_item) in contexts.iter().enumerate() {
            let remove = cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.draft(cx).update(cx, |d, cx| d.remove_context(ix, cx));
            });
            match ctx_item {
                DraftCaptureContext::Text { label } => {
                    let fg = t.fg;
                    chips.push(
                        pill(&t, ("ctx", ix))
                            .group(SharedString::from(format!("ctx-{ix}")))
                            .cursor_pointer()
                            .hover(move |s| s.text_color(fg))
                            .on_click(remove)
                            .child(div().text_color(t.accent).child("#"))
                            .child(label.clone())
                            .child(div().text_color(t.faint).child("×"))
                            .into_any_element(),
                    );
                }
                DraftCaptureContext::Url {
                    url,
                    display_label,
                    status,
                } => {
                    let host = url_host(url);
                    let (title, note): (String, Option<&str>) =
                        match (display_label, status.as_deref()) {
                            (Some(label), _) if !label.trim().is_empty() => (label.clone(), None),
                            (_, Some("failed")) => (host.clone(), Some("no title")),
                            (_, Some("pending")) | (_, None) => (host.clone(), Some("fetching…")),
                            _ => (host.clone(), None),
                        };
                    let fg = t.fg;
                    chips.push(
                        pill(&t, ("ctx", ix))
                            .max_w(px(320.0))
                            .cursor_pointer()
                            .hover(move |s| s.text_color(fg))
                            .on_click(remove)
                            .child(div().text_color(t.accent).child("↗"))
                            .child(div().min_w_0().truncate().child(title))
                            .when_some(note, |el, note| {
                                el.child(meta(&t).text_color(t.faint).child(note))
                            })
                            .when(display_label.is_some(), |el| {
                                el.child(meta(&t).text_color(t.faint).child(host.clone()))
                            })
                            .child(div().text_color(t.faint).child("×"))
                            .into_any_element(),
                    );
                }
                DraftCaptureContext::Image(image) => {
                    let name = image.display_name();
                    let source: Option<gpui::ImageSource> = match image {
                        DraftImage::Pasted {
                            bytes, mime_type, ..
                        } => self.pasted_image(bytes, mime_type).map(Into::into),
                        other => other.preview_path().map(|p| PathBuf::from(p).into()),
                    };
                    let group = SharedString::from(format!("img-{ix}"));
                    images.push(
                        div()
                            .id(("img", ix))
                            .group(group.clone())
                            .relative()
                            .flex_none()
                            .size(px(76.0))
                            .rounded(t.radius)
                            .overflow_hidden()
                            .border_1()
                            .border_color(t.hairline)
                            .bg(t.sidebar)
                            .map(|el| match source {
                                Some(src) => el.child(
                                    img(src)
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .with_fallback({
                                            let t = t.clone();
                                            let name = name.clone();
                                            move || {
                                                meta(&t)
                                                    .p(px(6.0))
                                                    .child(name.clone())
                                                    .into_any_element()
                                            }
                                        }),
                                ),
                                None => el.child(meta(&t).p(px(6.0)).child(name.clone())),
                            })
                            .child(
                                div()
                                    .id(("img-remove", ix))
                                    .absolute()
                                    .top(px(4.0))
                                    .right(px(4.0))
                                    .size(px(18.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(999.0))
                                    .bg(t.fg)
                                    .text_color(t.bg)
                                    .text_size(px(11.0))
                                    .cursor_pointer()
                                    .opacity(0.0)
                                    .group_hover(group, |s| s.opacity(1.0))
                                    .on_click(remove)
                                    .child("×"),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        let composer = div()
            .key_context("ContextInput")
            .flex_1()
            .min_w(px(180.0))
            .child(
                Input::new(&self.context_input)
                    .appearance(false)
                    .prefix(div().text_color(t.faint).child("+"))
                    .text_size(t.small_size)
                    .px_0(),
            );

        let belt_row = (!belt.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(div().flex().flex_wrap().gap(px(6.0)).children(
                    belt.into_iter().enumerate().map(|(ix, s)| {
                        let active = ix == active_suggestion;
                        let label = s.label.clone();
                        pill(&t, ("suggestion", ix))
                            .cursor_pointer()
                            .when(active, |el| {
                                el.border_color(t.accent).bg(t.accent_soft).text_color(t.fg)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.draft(cx)
                                    .update(cx, |d, cx| d.add_text_context(label.clone(), cx));
                                this.context_input
                                    .update(cx, |i, cx| i.set_value("", window, cx));
                            }))
                            .map(|el| match s.kind {
                                SuggestionKind::Create => el
                                    .child(div().text_color(t.accent).child("+"))
                                    .child(format!("Create “{}”", s.label)),
                                SuggestionKind::Existing => el
                                    .child(div().text_color(t.accent).child("#"))
                                    .child(s.label.clone())
                                    .child(
                                        meta(&t).text_color(t.faint).child(s.use_count.to_string()),
                                    ),
                            })
                            .into_any_element()
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(4.0))
                        .child(kbd(&t, "↑↓"))
                        .child(kbd(&t, "Tab")),
                )
        });

        let dock = div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .max_w(t.measure)
            .px(px(32.0))
            .pb(px(18.0))
            .gap(px(10.0))
            .child(div().h(px(1.0)).w_full().bg(t.hairline))
            .when(carried_over, |el| {
                el.child(
                    meta(&t)
                        .text_color(t.faint)
                        .child("Kept from your last note — save an empty note to clear them"),
                )
            })
            .when(!images.is_empty(), |el| {
                el.child(div().flex().flex_wrap().gap(px(8.0)).children(images))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .children(chips)
                    .child(composer),
            )
            .children(belt_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .ml(px(-8.0))
                            .child(ghost_button(&t, "attach-image", "Attach image").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.on_attach_image(&AttachImage, window, cx);
                                }),
                            ))
                            .child(ghost_button(&t, "paste-image", "Paste image").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.on_paste_image(&PasteImage, window, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .when(analysis, |el| {
                                el.child(meta(&t).text_color(t.accent).child("analysis on"))
                            })
                            .child(meta(&t).child(match words {
                                0 => String::new(),
                                1 => "1 word".to_string(),
                                n => format!("{n} words"),
                            }))
                            .child(
                                primary_button(&t, "save-note", "Save")
                                    .when(saving, |el| el.opacity(0.6))
                                    .child(
                                        div()
                                            .font_family(t.mono_font.clone())
                                            .text_size(px(10.5))
                                            .opacity(0.7)
                                            .child(format!("{}↵", mod_key())),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.draft(cx).update(cx, |d, cx| d.save(cx));
                                    })),
                            ),
                    ),
            );

        div().flex().flex_col().size_full().child(top).child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .min_h_0()
                .child(prose)
                .child(dock),
        )
    }
}

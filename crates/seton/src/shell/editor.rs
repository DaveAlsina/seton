//! The scholar's page: a serene writing column on the left and, past a
//! hairline, the Living Margin — where tags, references, images and related
//! past notes gather beside the prose instead of piling up beneath it.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, Context, Div, Focusable, HighlightStyle, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    StyledText, Window, anchored, deferred, div, img, px, relative,
};
use gpui_component::input::{Input, Textarea};
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage, url_display_host};
use seton_core::logic::format::format_history_timestamp;
use seton_core::logic::memory::{NoteRelation, RecallGrade};
use seton_core::logic::resonance::{GhostReason, GhostTag, ResonantEcho};

use super::formatting::with_formatting;
use super::widgets::{
    ChipAction, ChipLook, PopoverOptions, alt_key, chip_body, chip_button, chip_divider,
    context_chip, ghost_button, ghost_tag_pill, jev_status, kbd, meta, mod_key, primary_button,
    quote_block, semantic_cue, shortcut, suggestion_popover, url_host,
};
use super::{MARGIN_WIDTH, SetonShell};
use crate::actions::{
    AttachImage, ClearContexts, NewNote, PasteImage, SaveNote, SuggestMarginalia, ToggleMargin,
    ToggleStickyContexts,
};
use crate::theme::SetonTheme;

/// Everything the margin shows, read out of the draft before rendering so the
/// margin's listeners can borrow the shell freely.
struct MarginModel {
    contexts: Vec<DraftCaptureContext>,
    inline_tags: Vec<String>,
    ghosts: Vec<GhostTag>,
    echoes: Vec<ResonantEcho>,
    /// Graded recall attempts for echoes the writer has recalled or revealed.
    revealed: HashMap<String, RecallGrade>,
    /// Echo ids whose recall attempt is being graded right now.
    grading: Vec<String>,
    prose_urls: Vec<String>,
    filters: Vec<String>,
    sticky: bool,
    armed_last: bool,
    has_typed: bool,
    active_suggestion: Option<usize>,
    /// `Some(thinking)` when Jev is configured; `None` hides its status.
    jev: Option<bool>,
}

/// Side padding inside the margin column.
const MARGIN_PAD: f32 = 20.0;

impl SetonShell {
    pub(super) fn render_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let prose_urls = self.unattached_prose_urls(cx);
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
        let words = draft.body().split_whitespace().count();
        let dirty = draft.is_dirty();
        let saving = draft.is_saving();
        let analysis = draft.request_analysis_after_save();
        let model = MarginModel {
            contexts: draft.contexts().to_vec(),
            inline_tags: draft.inline_prose_tags(),
            ghosts: draft.ghost_tags().to_vec(),
            echoes: draft.echoes().to_vec(),
            revealed: draft
                .echoes()
                .iter()
                .filter_map(|e| {
                    draft
                        .revealed_recall(&e.id)
                        .map(|g| (e.id.clone(), g.clone()))
                })
                .collect(),
            grading: draft
                .echoes()
                .iter()
                .filter(|e| draft.is_grading_recall(&e.id))
                .map(|e| e.id.clone())
                .collect(),
            prose_urls,
            filters: library.active_filter_labels().to_vec(),
            sticky: draft.sticky_contexts(),
            armed_last: draft.is_last_chip_armed(),
            has_typed: !draft.context_input_draft().trim().is_empty(),
            active_suggestion: draft.active_suggestion_index(),
            jev: draft.is_jev_configured(cx).then(|| draft.is_jev_thinking()),
        };
        let compare_current = self
            .comparing_echo
            .is_some()
            .then(|| excerpt(draft.body(), 900));
        let armed_delete = editing_id.is_some() && self.pending_delete == editing_id;
        let reading = self.preview;

        let docked = self.margin_docked(&t, window);
        let drawer = !self.margin_fits(&t, window) && self.margin_peek;
        let margin_items = model.contexts.len()
            + model.inline_tags.len()
            + model.ghosts.len()
            + model.echoes.len();
        let resonating = !model.ghosts.is_empty() || !model.echoes.is_empty();
        let tagless = model.contexts.is_empty() && model.inline_tags.is_empty();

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

        // Margin toggle: quiet when the margin is beside you; when it is tucked
        // away it carries a count, and an ink dot if something is resonating.
        let margin_shown = docked || drawer;
        let margin_toggle = ghost_button(&t, "toggle-margin", "Margin")
            .when(margin_shown, |el| el.text_color(t.fg))
            .when(!margin_shown && margin_items > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .h(px(16.0))
                        .px(px(6.0))
                        .rounded(px(999.0))
                        .bg(t.fg)
                        .text_color(t.bg)
                        .font_family(t.mono_font.clone())
                        .text_size(px(10.5))
                        .when(resonating, |el| {
                            el.child(div().size(px(5.0)).rounded(px(999.0)).bg(t.bg))
                        })
                        .child(margin_items.to_string()),
                )
            })
            .child(kbd(&t, shortcut("M")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.on_toggle_margin(&ToggleMargin, window, cx);
            }));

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
                    )
                    .child(div().w(px(1.0)).h(px(14.0)).mx(px(4.0)).bg(t.hairline))
                    .child(margin_toggle),
            );

        // ── prose ───────────────────────────────────────────────────────
        let body = self.draft(cx).read(cx).body().to_string();
        let body_empty = body.trim().is_empty();
        let prose = with_formatting(div().key_context("Editor"), &self.editor_input)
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
                    .child(if reading {
                        self.render_preview(&t, &body, window, cx)
                    } else {
                        Textarea::new(&self.editor_input)
                            .appearance(false)
                            .h_full()
                            .text_size(t.prose_size)
                            .line_height(relative(1.7))
                            .text_color(t.fg)
                            .p_0()
                            .into_any_element()
                    }),
            );

        // ── writing footer: count, a whisper of how tagging works, save ──
        let hint = (!reading && tagless).then(|| {
            meta(&t).text_color(t.faint).child(if body_empty {
                "Write freely. Type #word to tag in passing."
            } else {
                "#word in prose becomes a tag"
            })
        });
        let footer =
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .w_full()
                .max_w(t.measure)
                .h(px(52.0))
                .px(px(32.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .min_w_0()
                        .child(meta(&t).flex_none().child(match words {
                            0 => "0 words".to_string(),
                            1 => "1 word".to_string(),
                            n => format!("{n} words"),
                        }))
                        .when(analysis, |el| {
                            el.child(meta(&t).text_color(t.accent).child("analysis on"))
                        })
                        .children(hint.map(|h| h.min_w_0().truncate())),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.0))
                        .when(!reading, |el| {
                            el.child(ghost_button(&t, "attach-image", "Attach").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.on_attach_image(&AttachImage, window, cx);
                                }),
                            ))
                            .child(ghost_button(&t, "paste-image", "Paste image").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.on_paste_image(&PasteImage, window, cx);
                                }),
                            ))
                            .child(div().w(px(10.0)))
                        })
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
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.on_save(&SaveNote, window, cx);
                                })),
                        ),
                );

        let writing = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(top)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .flex_1()
                    .min_h_0()
                    .child(prose)
                    .child(footer),
            );

        let margin = (docked || drawer).then(|| self.render_margin(&t, model, window, cx));
        let compare = self
            .comparing_echo
            .clone()
            .zip(compare_current)
            .map(|(echo, current)| self.render_compare_overlay(&t, &echo, current, cx));

        div()
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .child(writing)
            .map(|el| match margin {
                Some(margin) if docked => el.child(
                    div()
                        .flex_none()
                        .w(px(MARGIN_WIDTH))
                        .h_full()
                        .border_l_1()
                        .border_color(t.hairline)
                        .bg(t.sidebar)
                        .child(margin),
                ),
                Some(margin) => el
                    .child(
                        div()
                            .id("margin-scrim")
                            .absolute()
                            .inset_0()
                            .bg(t.scrim)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.margin_peek = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("margin-drawer")
                            .occlude()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(MARGIN_WIDTH))
                            .border_l_1()
                            .border_color(t.rule)
                            .bg(t.sidebar)
                            .shadow_lg()
                            .child(margin),
                    ),
                None => el,
            })
            .children(compare)
    }

    // ── the Living Margin ───────────────────────────────────────────────────

    fn render_margin(
        &mut self,
        t: &SetonTheme,
        m: MarginModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reading = self.preview;
        let tags = self.render_tags_section(t, &m, window, cx);
        let refs = self.render_refs_section(t, &m, cx);
        let plates = self.render_plates_section(t, &m, cx);
        let echoes = self.render_echoes_section(t, &m, window, cx);
        let jev = m.jev;

        let quiet = m.contexts.is_empty()
            && m.inline_tags.is_empty()
            && m.ghosts.is_empty()
            && m.echoes.is_empty()
            && m.prose_urls.is_empty();
        let empty_note = quiet.then(|| {
            div()
                .px(px(MARGIN_PAD))
                .pt(px(6.0))
                .font_family(t.prose_font.clone())
                .italic()
                .text_size(t.small_size)
                .line_height(relative(1.55))
                .text_color(t.muted)
                .child(if reading {
                    "Press Alt+S (✦ Suggest) to check older notes, spot conflicts, or recall related ideas."
                } else {
                    "Type #word for tags, paste links, or press Alt+S (✦ Suggest) to check older notes, recall ideas, and compare conflicts."
                })
        });

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.0))
            .px(px(MARGIN_PAD))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.0))
                    .child(
                        div()
                            .font_family(t.prose_font.clone())
                            .italic()
                            .text_size(px(15.0))
                            .text_color(t.ink_soft)
                            .child("Marginalia"),
                    )
                    .child({
                        let (hover, fg) = (t.hover, t.fg);
                        let suggest_label = match jev {
                            Some(true) => jev_status(t, "margin-jev", true),
                            Some(false) => div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(meta(t).text_color(t.muted).child("✦ Suggest"))
                                .child(kbd(
                                    t,
                                    if cfg!(target_os = "macos") {
                                        "⌥S"
                                    } else {
                                        "Alt S"
                                    },
                                ))
                                .into_any_element(),
                            None => div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(meta(t).text_color(t.muted).child("Suggest"))
                                .child(kbd(
                                    t,
                                    if cfg!(target_os = "macos") {
                                        "⌥S"
                                    } else {
                                        "Alt S"
                                    },
                                ))
                                .into_any_element(),
                        };
                        div()
                            .id("margin-suggest")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover).text_color(fg))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_suggest_marginalia(&SuggestMarginalia, window, cx);
                            }))
                            .child(suggest_label)
                    }),
            )
            .child(
                div()
                    .id("margin-close")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.0))
                    .rounded(px(999.0))
                    .text_color(t.faint)
                    .cursor_pointer()
                    .hover({
                        let (hover, fg) = (t.hover, t.fg);
                        move |s| s.bg(hover).text_color(fg)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_margin(&ToggleMargin, window, cx);
                    }))
                    .child("×"),
            );

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(
                div()
                    .id("living-margin")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .pb(px(28.0))
                    .gap(px(26.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.margin_scroll)
                    .child(tags)
                    .children(empty_note)
                    .children(refs)
                    .children(plates)
                    .children(echoes),
            )
            .into_any_element()
    }

    /// i. Tags — attached pills, `#tags` written in the prose, and ghosts the
    /// prose suggests; the quiet composer sits just beneath them.
    fn render_tags_section(
        &mut self,
        t: &SetonTheme,
        m: &MarginModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reading = self.preview;
        let armed_ix = m.armed_last.then(|| m.contexts.len().saturating_sub(1));
        let mut pills: Vec<AnyElement> = Vec::new();

        for (ix, item) in m.contexts.iter().enumerate() {
            let DraftCaptureContext::Text { label } = item else {
                continue;
            };
            let group = SharedString::from(format!("tag-{ix}"));
            let filtered = m.filters.iter().any(|f| f.eq_ignore_ascii_case(label));
            let look = ChipLook {
                armed: armed_ix == Some(ix),
                sticky: m.sticky,
                filtered,
            };
            let tag = label.clone();
            pills.push(
                context_chip(t, ("tag", ix), group.clone(), look)
                    .max_w(px(MARGIN_WIDTH - 2.0 * MARGIN_PAD))
                    .child(
                        chip_body(t, ("tag-body", ix), true)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.filter_by_tag(tag.clone(), window, cx);
                            }))
                            .child(div().text_color(t.accent).child("#"))
                            .child(div().min_w_0().truncate().child(label.clone())),
                    )
                    .when(!reading, |el| {
                        el.child(chip_divider(t)).child(
                            chip_button(t, ("tag-x", ix), group, ChipAction::Remove).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.draft(cx).update(cx, |d, cx| d.remove_context(ix, cx));
                                }),
                            ),
                        )
                    })
                    .into_any_element(),
            );
        }

        // Tags written in the prose: no frame, just ink over a dashed rule,
        // with a pilcrow to say where they came from.
        for (ix, label) in m.inline_tags.iter().enumerate() {
            let tag = label.clone();
            let fg = t.fg;
            pills.push(
                div()
                    .id(("prose-tag", ix))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(1.0))
                    .h(px(24.0))
                    .px(px(2.0))
                    .text_size(t.small_size)
                    .text_color(t.ink_soft)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(fg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.filter_by_tag(tag.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_dashed()
                            .border_color(t.muted)
                            .child(div().text_color(t.accent).opacity(0.7).child("#"))
                            .child(div().max_w(px(180.0)).truncate().child(label.clone())),
                    )
                    .child(
                        div()
                            .font_family(t.prose_font.clone())
                            .text_size(px(10.0))
                            .text_color(t.faint)
                            .mb(px(6.0))
                            .child("¶"),
                    )
                    .into_any_element(),
            );
        }

        let has_tags = !pills.is_empty();
        let has_inline = !m.inline_tags.is_empty();
        let pill_flow = has_tags.then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(pills)
        });
        let inline_caption = has_inline.then(|| {
            meta(t)
                .text_color(t.faint)
                .child("¶ written in prose — kept on save")
        });

        // Ghosts: what the prose seems to be about. Hidden while reading so
        // nothing in Read mode can change the note.
        let ghosts = (!reading && !m.ghosts.is_empty()).then(|| {
            let rows = m.ghosts.iter().enumerate().map(|(ix, g)| {
                let group = SharedString::from(format!("ghost-{ix}"));
                let reason = match &g.reason {
                    GhostReason::ProseMatch(term) => meta(t).child(format!("“{term}”")),
                    GhostReason::CoOccursWith(seed) => meta(t).child(format!("via #{seed}")),
                    GhostReason::Semantic(pct) => semantic_cue(t, *pct),
                };
                let label = g.label.clone();
                let (danger, danger_soft) = (t.danger, t.danger_soft);
                div()
                    .id(("ghost-row", ix))
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(26.0))
                    .child(
                        kbd(t, alt_key(ix + 1))
                            .text_color(t.faint)
                            .border_color(t.hairline),
                    )
                    .child(
                        ghost_tag_pill(t, ("ghost", ix), &g.label, g.strength)
                            .max_w(px(120.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.promote_ghost_slot(ix, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.faint)
                            .child(reason),
                    )
                    .child(
                        div()
                            .id(("ghost-x", ix))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(18.0))
                            .rounded(px(999.0))
                            .text_size(px(11.5))
                            .text_color(t.faint)
                            .cursor_pointer()
                            .opacity(0.0)
                            .group_hover(group, |s| s.opacity(1.0))
                            .hover(move |s| s.bg(danger_soft).text_color(danger))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_ghost(label.clone(), cx);
                            }))
                            .child("×"),
                    )
            });
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    meta(t)
                        .text_color(t.muted)
                        .font_family(t.prose_font.clone())
                        .italic()
                        .text_size(t.small_size)
                        .pb(px(2.0))
                        .child("perhaps also…"),
                )
                .children(rows)
        });

        // Header controls: Sticky and Clear, tucked out of the way.
        let attached_any = !m.contexts.is_empty();
        let sticky = m.sticky;
        let (fg, accent) = (t.fg, t.accent);
        let header_controls = (!reading).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .id("margin-sticky")
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(999.0))
                        .font_family(t.mono_font.clone())
                        .text_size(px(10.5))
                        .cursor_pointer()
                        .map(|el| {
                            if sticky {
                                el.bg(t.accent_soft).text_color(accent)
                            } else {
                                el.text_color(t.faint).hover(move |s| s.text_color(fg))
                            }
                        })
                        .child(div().size(px(6.0)).rounded(px(999.0)).map(|d| {
                            if sticky {
                                d.bg(accent)
                            } else {
                                d.border_1().border_color(t.muted)
                            }
                        }))
                        .child("sticky")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.on_toggle_sticky(&ToggleStickyContexts, window, cx);
                        })),
                )
                .when(attached_any, |el| {
                    el.child(
                        div()
                            .id("margin-clear")
                            .h(px(20.0))
                            .px(px(7.0))
                            .flex()
                            .items_center()
                            .rounded(px(999.0))
                            .font_family(t.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(t.faint)
                            .cursor_pointer()
                            .hover(move |s| s.text_color(fg))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_clear_contexts(&ClearContexts, window, cx);
                            }))
                            .child("clear"),
                    )
                })
        });

        let composer = (!reading).then(|| self.render_margin_composer(t, m, window, cx));
        // One click to the Ctrl+T checklist, for picking several tags at once.
        let picker = (!reading).then(|| {
            let (faint, fg, hover) = (t.faint, t.fg, t.hover);
            div()
                .id("margin-pick-tags")
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .h(px(24.0))
                .px(px(6.0))
                .ml(px(-6.0))
                .rounded(t.radius_sm)
                .text_size(t.small_size)
                .text_color(faint)
                .cursor_pointer()
                .hover(move |s| s.bg(hover).text_color(fg))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_tag_palette(window, cx);
                }))
                .child("Pick from all tags…")
                .child(kbd(t, shortcut("T")))
        });

        let tag_count = m
            .contexts
            .iter()
            .filter(|c| matches!(c, DraftCaptureContext::Text { .. }))
            .count()
            + m.inline_tags.len();
        section(t, "i.", "Tags", (tag_count > 0).then_some(tag_count))
            .map(|el| match header_controls {
                Some(controls) => el.child(
                    div()
                        .absolute()
                        .top(px(-3.0))
                        .right(px(MARGIN_PAD - 7.0))
                        .child(controls),
                ),
                None => el,
            })
            .children(pill_flow)
            .children(inline_caption)
            .children(composer)
            .children(picker)
            .children(ghosts)
            .into_any_element()
    }

    /// `+ Add tag or link`, with its suggestion list floating out over the
    /// prose (the margin is too narrow to hold it).
    fn render_margin_composer(
        &mut self,
        t: &SetonTheme,
        m: &MarginModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let (belt, ghost) = if focused {
            (self.suggestion_belt(cx), self.ghost_completion(cx))
        } else {
            (Vec::new(), None)
        };

        let ghost_hint = ghost.as_ref().map(|g| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(t.small_size)
                        .text_color(t.faint)
                        .child(g.suffix.clone()),
                )
                .child(kbd(t, "Tab"))
        });

        let popover = (!belt.is_empty()).then(|| {
            let tab_ix = ghost
                .as_ref()
                .and_then(|g| belt.iter().position(|s| s.label == g.full_label))
                .or(Some(0));
            let list = suggestion_popover(
                t,
                &belt,
                m.active_suggestion,
                PopoverOptions {
                    limit: 8,
                    compact: false,
                    tab_ix,
                    has_typed: m.has_typed,
                },
                |ix, row| {
                    let suggestion = belt[ix].clone();
                    row.on_click(cx.listener(move |this, _, window, cx| {
                        this.commit_suggestion(&suggestion, window, cx);
                    }))
                },
            );
            div()
                .absolute()
                .right_0()
                .top(relative(1.0))
                .child(deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.0))
                        .child(div().pt(px(6.0)).occlude().child(list)),
                ))
        });

        div()
            .key_context("ContextInput")
            .relative()
            .flex()
            .items_center()
            .h(px(30.0))
            .mt(px(2.0))
            .px(px(10.0))
            .rounded(t.radius_sm)
            .border_1()
            .map(|el| {
                if focused {
                    el.border_color(t.rule).bg(t.raised)
                } else {
                    el.border_color(t.hairline)
                }
            })
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.context_input)
                        .appearance(false)
                        .prefix(
                            div()
                                .text_color(if focused { t.accent } else { t.faint })
                                .child("+"),
                        )
                        .when_some(ghost_hint, |el, hint| el.suffix(hint))
                        .text_size(t.small_size)
                        .px_0(),
                ),
            )
            .children(popover)
            .into_any_element()
    }

    /// ii. References — attached links as cards with real titles, and links
    /// found in the prose offered as dashed ghost cards to pin.
    fn render_refs_section(
        &mut self,
        t: &SetonTheme,
        m: &MarginModel,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reading = self.preview;
        let armed_ix = m.armed_last.then(|| m.contexts.len().saturating_sub(1));
        let mut cards: Vec<AnyElement> = Vec::new();

        for (ix, item) in m.contexts.iter().enumerate() {
            let DraftCaptureContext::Url {
                url,
                display_label,
                status,
                quote,
            } = item
            else {
                continue;
            };
            let host = url_host(url);
            let titled = display_label
                .as_ref()
                .filter(|l| !l.trim().is_empty())
                .cloned();
            let (state, state_color) = match (&titled, status.as_deref()) {
                (Some(_), _) => (None, t.ok),
                (None, Some("failed")) => (Some("no title"), t.faint),
                (None, _) => (Some("fetching…"), t.accent),
            };
            let title = titled.unwrap_or_else(|| url.clone());
            let armed = armed_ix == Some(ix);
            let group = SharedString::from(format!("ref-{ix}"));
            let (open, copy) = (url.clone(), url.clone());
            let (rule, raised) = (t.rule, t.raised);

            cards.push(
                div()
                    .id(("ref", ix))
                    .group(group.clone())
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(11.0))
                    .py(px(9.0))
                    .rounded(t.radius_sm)
                    .border_1()
                    .border_color(if armed { t.danger } else { t.hairline })
                    .bg(if armed { t.danger_soft } else { t.bg })
                    .cursor_pointer()
                    .hover(move |s| s.border_color(rule).bg(raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_url(&open, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .pr(px(44.0))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(5.0))
                                    .rounded(px(999.0))
                                    .bg(state_color),
                            )
                            .child(meta(t).min_w_0().truncate().child(host))
                            .when_some(state, |el, s| {
                                el.child(meta(t).flex_none().text_color(t.faint).child(s))
                            }),
                    )
                    .child(
                        div()
                            .text_size(t.small_size)
                            .line_height(relative(1.4))
                            .text_color(t.fg)
                            .line_clamp(2)
                            .child(title),
                    )
                    .when_some(quote.as_deref(), |el, quote| {
                        el.child(quote_block(t, quote, 6))
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(5.0))
                            .right(px(4.0))
                            .flex()
                            .items_center()
                            .child(
                                chip_button(t, ("ref-copy", ix), group.clone(), ChipAction::Copy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.copy_url(&copy, cx);
                                    })),
                            )
                            .when(!reading, |el| {
                                el.child(
                                    chip_button(t, ("ref-x", ix), group, ChipAction::Remove)
                                        .opacity(0.0)
                                        .group_hover(SharedString::from(format!("ref-{ix}")), |s| {
                                            s.opacity(1.0)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.draft(cx)
                                                .update(cx, |d, cx| d.remove_context(ix, cx));
                                        })),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }

        // Links that only live in the prose: dashed, faint, one click to pin.
        for (ix, url) in m.prose_urls.iter().take(4).enumerate() {
            let host = url_display_host(url);
            let path = url
                .split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(url)
                .split_once('/')
                .map(|(_, p)| format!("/{p}"))
                .unwrap_or_default();
            let (open, pin) = (url.clone(), url.clone());
            let (rule, fg, hover) = (t.rule, t.fg, t.hover);
            cards.push(
                div()
                    .id(("prose-ref", ix))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(t.radius_sm)
                    .border_1()
                    .border_dashed()
                    .border_color(t.rule)
                    .cursor_pointer()
                    .hover(move |s| s.border_color(rule).bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_url(&open, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(t.small_size)
                                    .italic()
                                    .text_color(t.ink_soft)
                                    .truncate()
                                    .child(host),
                            )
                            .when(!path.is_empty() && path != "/", |el| {
                                el.child(meta(t).text_color(t.faint).truncate().child(path))
                            }),
                    )
                    .when(!reading, |el| {
                        el.child(
                            div()
                                .id(("prose-ref-pin", ix))
                                .flex_none()
                                .h(px(20.0))
                                .px(px(7.0))
                                .flex()
                                .items_center()
                                .rounded(px(999.0))
                                .border_1()
                                .border_color(t.hairline)
                                .font_family(t.mono_font.clone())
                                .text_size(px(10.5))
                                .text_color(t.muted)
                                .hover(move |s| s.text_color(fg).border_color(rule))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.attach_prose_url(pin.clone(), cx);
                                }))
                                .child("pin"),
                        )
                    })
                    .into_any_element(),
            );
        }

        if cards.is_empty() {
            return None;
        }
        let count = m
            .contexts
            .iter()
            .filter(|c| matches!(c, DraftCaptureContext::Url { .. }))
            .count();
        Some(
            section(t, "ii.", "References", (count > 0).then_some(count))
                .child(div().flex().flex_col().gap(px(8.0)).children(cards))
                .into_any_element(),
        )
    }

    /// iii. Plates — attached images, three to a row.
    fn render_plates_section(
        &mut self,
        t: &SetonTheme,
        m: &MarginModel,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reading = self.preview;
        let armed_ix = m.armed_last.then(|| m.contexts.len().saturating_sub(1));
        let mut plates: Vec<AnyElement> = Vec::new();

        for (ix, item) in m.contexts.iter().enumerate() {
            let DraftCaptureContext::Image(image) = item else {
                continue;
            };
            let name = image.display_name();
            let source: Option<gpui::ImageSource> = match image {
                DraftImage::Pasted {
                    bytes, mime_type, ..
                } => self.pasted_image(bytes, mime_type).map(Into::into),
                other => other.preview_path().map(|p| PathBuf::from(p).into()),
            };
            let armed = armed_ix == Some(ix);
            let group = SharedString::from(format!("plate-{ix}"));
            plates.push(
                div()
                    .id(("plate", ix))
                    .group(group.clone())
                    .relative()
                    .flex_none()
                    .size(px(72.0))
                    .rounded(t.radius_sm)
                    .overflow_hidden()
                    .border_1()
                    .border_color(if armed { t.danger } else { t.hairline })
                    .bg(t.bg)
                    .map(|el| match source {
                        Some(src) => el.child(
                            img(src)
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .with_fallback({
                                    let t = t.clone();
                                    let name = name.clone();
                                    move || {
                                        meta(&t).p(px(6.0)).child(name.clone()).into_any_element()
                                    }
                                }),
                        ),
                        None => el.child(meta(t).p(px(6.0)).child(name.clone())),
                    })
                    .when(armed, |el| {
                        el.child(div().absolute().inset_0().bg(t.danger_soft))
                    })
                    .when(!reading, |el| {
                        el.child(
                            div()
                                .id(("plate-x", ix))
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .size(px(18.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(999.0))
                                .bg(if armed { t.danger } else { t.fg })
                                .text_color(t.bg)
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .when(!armed, |el| {
                                    el.opacity(0.0).group_hover(group, |s| s.opacity(1.0))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.draft(cx).update(cx, |d, cx| d.remove_context(ix, cx));
                                }))
                                .child("×"),
                        )
                    })
                    .into_any_element(),
            );
        }

        if plates.is_empty() {
            return None;
        }
        let count = plates.len();
        Some(
            section(t, "iii.", "Images", Some(count))
                .child(div().flex().flex_wrap().gap(px(10.0)).children(plates))
                .into_any_element(),
        )
    }

    /// iv. From your notes — older notes related to this one. Dimmer than the
    /// tags so they never compete with the writing. A note due for recall
    /// arrives veiled; a conflicting or similar note offers a side-by-side
    /// compare; anything else peeks open in place.
    fn render_echoes_section(
        &mut self,
        t: &SetonTheme,
        m: &MarginModel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if m.echoes.is_empty() {
            return None;
        }
        let peeked = self.peeked_echo.clone();
        let recalling = self.active_recall_id.clone();
        let cards: Vec<AnyElement> = m
            .echoes
            .iter()
            .enumerate()
            .map(|(ix, echo)| {
                if let Some(grade) = m.revealed.get(&echo.id) {
                    return self.render_revealed_echo(t, ix, echo, grade, cx);
                }
                if echo.is_due
                    && !matches!(
                        echo.relation,
                        NoteRelation::Conflict | NoteRelation::Connection
                    )
                {
                    let state = if recalling.as_deref() == Some(echo.id.as_str()) {
                        VeilState::Recalling
                    } else if m.grading.contains(&echo.id) {
                        VeilState::Checking
                    } else {
                        VeilState::Idle
                    };
                    return self.render_veiled_echo(t, ix, echo, state, cx);
                }
                let open = peeked.as_deref() == Some(echo.id.as_str());
                self.render_open_echo(t, ix, echo, open, cx)
            })
            .collect();

        Some(
            section(t, "iv.", "From your notes", Some(m.echoes.len()))
                .child(
                    meta(t)
                        .mt(px(-6.0))
                        .text_color(t.faint)
                        .child("older notes related to this one"),
                )
                .child(div().flex().flex_col().gap(px(8.0)).children(cards))
                .into_any_element(),
        )
    }

    /// A past note due for recall: its words are pressed out of sight under
    /// faint ink bars until the writer recalls it or chooses to reveal it.
    fn render_veiled_echo(
        &mut self,
        t: &SetonTheme,
        ix: usize,
        echo: &ResonantEcho,
        state: VeilState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (recall_id, reveal_id) = (echo.id.clone(), echo.id.clone());

        let bars = div().flex().flex_col().gap(px(7.0)).py(px(2.0)).children(
            [0.92, 0.78, 0.54].into_iter().map(|w| {
                div()
                    .w(relative(w))
                    .h(px(7.0))
                    .rounded(px(2.0))
                    .bg(t.fg.opacity(0.12))
            }),
        );

        let actions: AnyElement =
            match state {
                VeilState::Recalling => div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div().border_b_1().border_color(t.rule).pb(px(2.0)).child(
                            Input::new(&self.recall_input)
                                .appearance(false)
                                .text_size(t.small_size)
                                .p_0(),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(2.0))
                            .child(ghost_button(t, ("recall-reveal", ix), "Reveal").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.reveal_recall(reveal_id.clone(), window, cx);
                                }),
                            ))
                            .child(
                                ghost_button(t, ("recall-check", ix), "Check ↵")
                                    .text_color(t.fg)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.submit_active_recall(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element(),
                VeilState::Checking => meta(t)
                    .text_color(t.faint)
                    .child("checking…")
                    .into_any_element(),
                VeilState::Idle => {
                    div()
                        .flex()
                        .gap(px(2.0))
                        .ml(px(-8.0))
                        .child(ghost_button(t, ("recall-start", ix), "Recall").on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_recall(recall_id.clone(), window, cx);
                            }),
                        ))
                        .child(ghost_button(t, ("recall-reveal", ix), "Reveal").on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.reveal_recall(reveal_id.clone(), window, cx);
                            }),
                        ))
                        .into_any_element()
                }
            };

        echo_card(t, ("echo", ix))
            .border_color(if state == VeilState::Recalling {
                t.ink_soft
            } else {
                t.hairline
            })
            .child(echo_cue(t, echo))
            .child(
                div()
                    .font_family(t.prose_font.clone())
                    .italic()
                    .text_size(t.small_size)
                    .text_color(t.ink_soft)
                    .child("You wrote about this"),
            )
            .child(bars)
            .child(actions)
            .into_any_element()
    }

    /// After a recall or reveal: the note's sentences in ink as dark as they
    /// were remembered — what stuck reads plainly, what slipped reads pale.
    fn render_revealed_echo(
        &mut self,
        t: &SetonTheme,
        ix: usize,
        echo: &ResonantEcho,
        grade: &RecallGrade,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut text = String::new();
        let mut runs = Vec::new();
        for sentence in &grade.sentences {
            if !text.is_empty() {
                text.push(' ');
            }
            let start = text.len();
            text.push_str(sentence.text.trim());
            let ink = match sentence.recall_pct {
                60.. => 1.0,
                35..60 => 0.68,
                _ => 0.38,
            };
            runs.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(t.fg.opacity(ink)),
                    ..Default::default()
                },
            ));
        }
        if text.is_empty() {
            text = echo.body_excerpt.clone();
        }
        let open_id = echo.id.clone();
        let accent = t.accent;

        echo_card(t, ("echo", ix))
            .border_color(t.ink_soft)
            .child(echo_cue(t, echo))
            .child(
                div()
                    .font_family(t.prose_font.clone())
                    .text_size(t.small_size)
                    .line_height(relative(1.6))
                    .text_color(t.fg)
                    .child(StyledText::new(SharedString::from(text)).with_highlights(runs)),
            )
            .child(
                div()
                    .id(("echo-open", ix))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(t.small_size)
                    .text_color(t.ink_soft)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.peeked_echo = None;
                        this.open_note(open_id.clone(), window, cx);
                    }))
                    .child("Open note →"),
            )
            .into_any_element()
    }

    /// An open past note. Conflicting and similar notes carry a coloured
    /// hairline, a plain caption and a Compare button; click to peek in place.
    fn render_open_echo(
        &mut self,
        t: &SetonTheme,
        ix: usize,
        echo: &ResonantEcho,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (toggle_id, open_id) = (echo.id.clone(), echo.id.clone());
        let (hover, rule) = (t.hover, t.rule);

        let (line, caption): (Option<gpui::Hsla>, Option<(String, gpui::Hsla)>) =
            match echo.relation {
                NoteRelation::Conflict => (Some(t.danger), Some(("Conflict".into(), t.danger))),
                NoteRelation::Connection => (
                    Some(t.accent),
                    Some((
                        echo.relation_note
                            .clone()
                            .unwrap_or_else(|| "Similar idea".into()),
                        t.accent,
                    )),
                ),
                _ => (None, None),
            };
        let comparable = line.is_some();

        let mut why: Vec<String> = echo.shared_tags.iter().map(|s| format!("#{s}")).collect();
        why.extend(echo.matched_terms.iter().map(|s| format!("“{s}”")));
        let why = why.into_iter().take(4).collect::<Vec<_>>().join("  ");

        let peek =
            open.then(|| {
                let (fg, accent) = (t.fg, t.accent);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .font_family(t.prose_font.clone())
                            .text_size(t.small_size)
                            .line_height(relative(1.6))
                            .text_color(t.ink_soft)
                            .line_clamp(9)
                            .child(echo.body_excerpt.clone()),
                    )
                    .when(!echo.tags.is_empty(), |el| {
                        el.child(div().flex().flex_wrap().gap(px(6.0)).children(
                            echo.tags.iter().map(|tag| {
                                meta(t)
                                    .text_color(if echo.shared_tags.contains(tag) {
                                        t.ink_soft
                                    } else {
                                        t.faint
                                    })
                                    .child(format!("#{tag}"))
                            }),
                        ))
                    })
                    .child(
                        div()
                            .id(("echo-open", ix))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(t.small_size)
                            .text_color(t.ink_soft)
                            .cursor_pointer()
                            .hover(move |s| s.text_color(accent))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.peeked_echo = None;
                                this.open_note(open_id.clone(), window, cx);
                            }))
                            .child(div().text_color(fg).child("Open note"))
                            .child("→"),
                    )
            });

        let compare = comparable.then(|| {
            let echo = echo.clone();
            ghost_button(t, ("echo-compare", ix), "Compare")
                .ml(px(-8.0))
                .text_color(t.fg)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_compare(echo.clone(), window, cx);
                }))
        });

        echo_card(t, ("echo", ix))
            .cursor_pointer()
            .map(|el| match (line, open) {
                (Some(color), _) => el
                    .border_color(color)
                    .when(open, |el| el.bg(t.raised))
                    .when(!open, |el| el.hover(move |s| s.bg(hover))),
                (None, true) => el.border_color(t.ink_soft).bg(t.raised),
                (None, false) => el
                    .border_color(t.hairline)
                    .opacity(0.82)
                    .hover(move |s| s.bg(hover).border_color(rule).opacity(1.0)),
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_peek_echo(toggle_id.clone(), cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(
                                meta(t)
                                    .flex_none()
                                    .text_color(t.faint)
                                    .child(format_history_timestamp(&echo.updated_at)),
                            )
                            .when_some(caption, |el, (label, color)| {
                                el.child(
                                    meta(t).min_w_0().truncate().text_color(color).child(label),
                                )
                            })
                            .when(!comparable, |el| {
                                el.when_some(echo.semantic_score, |el, pct| {
                                    el.child(semantic_cue(t, pct))
                                })
                            }),
                    )
                    .child(meta(t).flex_none().text_color(t.faint).child(if open {
                        "−"
                    } else {
                        "+"
                    })),
            )
            .child(
                div()
                    .font_family(t.prose_font.clone())
                    .italic()
                    .text_size(t.small_size)
                    .line_height(relative(1.45))
                    .text_color(if open { t.fg } else { t.ink_soft })
                    .line_clamp(2)
                    .child(echo.preview.clone()),
            )
            .when(!why.is_empty() && !open && !comparable, |el| {
                el.child(meta(t).text_color(t.faint).truncate().child(why))
            })
            .children(peek)
            .children(compare)
            .into_any_element()
    }

    /// The side-by-side Compare card: the note being written beside the past
    /// note it conflicts with or echoes, and one question to settle them.
    fn render_compare_overlay(
        &mut self,
        t: &SetonTheme,
        echo: &ResonantEcho,
        current: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (question, line) = match echo.relation {
            NoteRelation::Connection => ("What's the shared takeaway?", t.accent),
            _ => ("Which holds, and when?", t.danger),
        };
        let past_cue = std::iter::once(format_history_timestamp(&echo.updated_at))
            .chain(echo.source_label.clone())
            .collect::<Vec<_>>()
            .join(" · ");

        let column = |label: &'static str, cue: Option<String>, body: String| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(8.0))
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .font_family(t.prose_font.clone())
                                .text_size(px(14.0))
                                .text_color(t.fg)
                                .child(label),
                        )
                        .children(
                            cue.map(|c| meta(t).min_w_0().truncate().text_color(t.faint).child(c)),
                        ),
                )
                .child(
                    div()
                        .font_family(t.prose_font.clone())
                        .text_size(t.small_size)
                        .line_height(relative(1.6))
                        .text_color(t.ink_soft)
                        .line_clamp(12)
                        .child(if body.trim().is_empty() {
                            "Nothing written yet.".to_string()
                        } else {
                            body
                        }),
                )
        };

        let past = column("Past note", Some(past_cue), echo.body_excerpt.clone()).when(
            !echo.tags.is_empty(),
            |el| {
                el.child(
                    div().flex().flex_wrap().gap(px(6.0)).children(
                        echo.tags
                            .iter()
                            .map(|tag| meta(t).text_color(t.faint).child(format!("#{tag}"))),
                    ),
                )
            },
        );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(32.0))
            .child(
                div()
                    .id("compare-scrim")
                    .absolute()
                    .inset_0()
                    .bg(t.scrim)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_compare(window, cx);
                    })),
            )
            .child(
                div()
                    .id("compare-card")
                    .occlude()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(22.0))
                    .w_full()
                    .max_w(px(760.0))
                    .px(px(28.0))
                    .py(px(24.0))
                    .rounded(t.radius)
                    .border_1()
                    .border_color(t.rule)
                    .bg(t.bg)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .gap(px(24.0))
                            .child(column("Current note", None, current))
                            .child(div().flex_none().w(px(1.0)).bg(t.hairline))
                            .child(past),
                    )
                    .child(div().h(px(1.0)).bg(t.hairline))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .pl(px(14.0))
                            .border_l_2()
                            .border_color(line)
                            .child(
                                div()
                                    .font_family(t.prose_font.clone())
                                    .italic()
                                    .text_size(px(17.0))
                                    .text_color(t.fg)
                                    .child(question),
                            )
                            .child(
                                div().border_b_1().border_color(t.rule).pb(px(3.0)).child(
                                    Input::new(&self.compare_input)
                                        .appearance(false)
                                        .text_size(t.prose_size)
                                        .p_0(),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap(px(6.0))
                            .child(ghost_button(t, "compare-cancel", "Cancel").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.close_compare(window, cx);
                                }),
                            ))
                            .child(
                                primary_button(t, "compare-save", "Save note")
                                    .child(
                                        div()
                                            .font_family(t.mono_font.clone())
                                            .text_size(px(10.5))
                                            .opacity(0.7)
                                            .child("↵"),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_compare(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// Where a veiled recall card stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VeilState {
    Idle,
    Recalling,
    Checking,
}

/// The shared frame of a past-note card: a left hairline and quiet padding.
fn echo_card(t: &SetonTheme, id: impl Into<gpui::ElementId>) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .gap(px(6.0))
        .pl(px(12.0))
        .pr(px(8.0))
        .py(px(8.0))
        .border_l_2()
        .rounded_r(t.radius_sm)
}

/// Date and, when known, the source — the cue that jogs memory.
fn echo_cue(t: &SetonTheme, echo: &ResonantEcho) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .child(
            meta(t)
                .flex_none()
                .text_color(t.faint)
                .child(format_history_timestamp(&echo.updated_at)),
        )
        .when_some(echo.source_label.clone(), |el, source| {
            el.child(meta(t).flex_none().text_color(t.faint).child("·"))
                .child(
                    meta(t)
                        .min_w_0()
                        .truncate()
                        .text_color(t.muted)
                        .child(source),
                )
        })
}

/// A margin section: a roman numeral hung in the gutter, a serif title, a
/// count, and a short rule — the apparatus of an annotated edition.
fn section(
    t: &SetonTheme,
    numeral: &'static str,
    title: &'static str,
    count: Option<usize>,
) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .px(px(MARGIN_PAD))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(7.0))
                .child(meta(t).text_color(t.faint).w(px(22.0)).child(numeral))
                .child(
                    div()
                        .font_family(t.prose_font.clone())
                        .text_size(px(14.0))
                        .text_color(t.fg)
                        .child(title),
                )
                .when_some(count, |el, n| {
                    el.child(meta(t).text_color(t.faint).child(n.to_string()))
                }),
        )
        .child(div().ml(px(29.0)).h(px(1.0)).w(px(28.0)).bg(t.rule))
}

/// The first `max` characters of `text`, cut on a word and marked with an ellipsis.
fn excerpt(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some((end, _)) => {
            let cut = text[..end].rfind(char::is_whitespace).unwrap_or(end);
            format!("{}…", text[..cut].trim_end())
        }
    }
}

use std::collections::HashSet;

use gpui_kit::{
    AnyElement, AppContext as _, AsyncApp, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use tokio::sync::mpsc as async_mpsc;
use yomichan_gpui::{
    LookupOutcome, LookupResultsEvent, LookupResultsView, MineMode, PendingNotesDb,
    SharedUiSettings, SharedYomichan, lookup_text,
};
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::ipc_handler::HostUiEvent;

pub(crate) struct ExternalPopupView {
    ycd: SharedYomichan,
    drafts: PendingNotesDb,
    ui_settings: SharedUiSettings,
    ui_tx: async_mpsc::UnboundedSender<HostUiEvent>,
    results_view: Entity<LookupResultsView>,
    pub(crate) pinned: bool,
    anki_check_gen: u64,
    _sub: gpui_kit::Subscription,
}

impl ExternalPopupView {
    pub(crate) fn new(
        ycd: SharedYomichan,
        drafts: PendingNotesDb,
        ui_settings: SharedUiSettings,
        ui_tx: async_mpsc::UnboundedSender<HostUiEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue_default = ui_settings.queue_notes_by_default();
        let results_view = cx.new(|cx| {
            let mut v = LookupResultsView::new(window, cx);
            v.set_queue_notes_by_default(queue_default, cx);
            v
        });
        let sub = cx.subscribe(&results_view, |this, _, ev, cx| match ev {
            LookupResultsEvent::RecursiveLookup(query) => {
                let ycd = this.ycd.clone();
                let q = query.clone();
                cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
                    let mut cx = cx.clone();
                    async move {
                        if let Ok(outcome) = cx
                            .background_executor()
                            .spawn(async move { lookup_text(&ycd, &q) })
                            .await
                        {
                            let _ = this.update(&mut cx, |this, cx| {
                                this.check_anki_for_outcome(&outcome, cx);
                                this.results_view
                                    .update(cx, |v, cx| v.push_recursive_result(outcome, cx));
                            });
                        }
                    }
                })
                .detach();
            }
            LookupResultsEvent::MineEntry {
                entry_idx,
                entry,
                sentence,
                mode,
            } => {
                let ycd = this.ycd.clone();
                let drafts = this.drafts.clone();
                let profile = this.ycd.active_profile_name();
                let ui_tx = this.ui_tx.clone();
                let queue_default = this.ui_settings.queue_notes_by_default();
                let entry = entry.clone();
                let sentence = sentence.clone();
                let mode = *mode;
                let idx = *entry_idx;
                let primary_term = entry
                    .headwords
                    .first()
                    .map(|hw| hw.term.clone())
                    .unwrap_or_default();
                cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
                    let mut cx = cx.clone();
                    async move {
                        let (status, added_to_anki, drafted) = cx
                            .background_executor()
                            .spawn(async move {
                                match mode {
                                    MineMode::SaveDraft => match drafts.insert_entry(
                                        &entry,
                                        sentence.as_deref(),
                                        None,
                                        None,
                                        &profile,
                                    ) {
                                        Ok(_) => ("Saved".to_string(), false, true),
                                        Err(derr) => (format!("Draft err: {derr}"), false, false),
                                    },
                                    MineMode::AddDuplicateToAnki => {
                                        let opts = NoteBuildOptions {
                                            sentence,
                                            allow_duplicates: true,
                                            ..Default::default()
                                        };
                                        let guard = ycd.0.read();
                                        let anki = guard.anki();
                                        match anki
                                            .build_note(&entry, &opts)
                                            .and_then(|n| anki.add_notes(&[n]))
                                        {
                                            Ok(_) => ("Added".to_string(), true, false),
                                            Err(err) => (format!("Err: {err}"), false, false),
                                        }
                                    }
                                    MineMode::Default => {
                                        if queue_default {
                                            return match drafts.insert_entry(
                                                &entry,
                                                sentence.as_deref(),
                                                None,
                                                None,
                                                &profile,
                                            ) {
                                                Ok(_) => ("Saved".to_string(), false, true),
                                                Err(derr) => {
                                                    (format!("Draft err: {derr}"), false, false)
                                                }
                                            };
                                        }
                                        match ycd
                                            .0
                                            .read()
                                            .anki()
                                            .add_entry(&entry, sentence.as_deref())
                                        {
                                            Ok(_) => ("Added".to_string(), true, false),
                                            Err(err) => match drafts.insert_entry(
                                                &entry,
                                                sentence.as_deref(),
                                                None,
                                                None,
                                                &profile,
                                            ) {
                                                Ok(_) => ("Drafted".to_string(), false, true),
                                                Err(derr) => (
                                                    format!("Err: {err} / {derr}"),
                                                    false,
                                                    false,
                                                ),
                                            },
                                        }
                                    }
                                }
                            })
                            .await;
                        if drafted {
                            let _ = ui_tx.send(HostUiEvent::RefreshDrafts);
                        }
                        let _ = this.update(&mut cx, |this, cx| {
                            let active_profile = this.ycd.active_profile_name();
                            let drafted_terms =
                                this.drafts.drafted_terms_for_profile(&active_profile);
                            this.results_view.update(cx, |v, cx| {
                                v.set_anki_status(idx, status, cx);
                                v.set_drafted_terms(drafted_terms, cx);
                                if added_to_anki {
                                    v.mark_term_in_anki(primary_term, cx);
                                }
                            });
                        });
                    }
                })
                .detach();
            }
            LookupResultsEvent::OpenInAnki { term } => {
                let ycd = this.ycd.clone();
                let term = term.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = ycd.0.read().anki().gui_browse_term(&term);
                    })
                    .detach();
            }
        });

        Self {
            ycd,
            drafts,
            ui_settings,
            ui_tx,
            results_view,
            pinned: false,
            anki_check_gen: 0,
            _sub: sub,
        }
    }

    pub(crate) fn set_result(
        &mut self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.pinned = false;
        self.check_anki_for_outcome(&outcome, cx);
        let active_profile = self.ycd.active_profile_name();
        let drafted = self.drafts.drafted_terms_for_profile(&active_profile);
        self.results_view.update(cx, |v, cx| {
            v.set_root_result(outcome, sentence, cx);
            v.set_drafted_terms(drafted, cx);
        });
        cx.notify();
    }

    fn check_anki_for_outcome(&mut self, outcome: &LookupOutcome, cx: &mut Context<Self>) {
        let mut terms = Vec::new();
        let mut seen = HashSet::new();
        for entry in &outcome.entries {
            for hw in &entry.headwords {
                if !hw.term.is_empty() && seen.insert(hw.term.clone()) {
                    terms.push(hw.term.clone());
                }
            }
        }
        if terms.is_empty() {
            return;
        }

        self.anki_check_gen = self.anki_check_gen.wrapping_add(1);
        let gen = self.anki_check_gen;
        let ycd = self.ycd.clone();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let found = cx
                    .background_executor()
                    .spawn(async move {
                        ycd.0
                            .read()
                            .anki()
                            .find_existing_terms(&terms)
                            .unwrap_or_default()
                    })
                    .await;

                let _ = this.update(&mut cx, |this, cx| {
                    if this.anki_check_gen != gen {
                        return;
                    }
                    this.results_view
                        .update(cx, |v, cx| v.set_existing_anki_terms(found, cx));
                });
            }
        })
        .detach();
    }

    fn render_header(&self, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().foreground;
        let active_profile = self.ycd.active_profile_name();
        let open_query = self
            .results_view
            .read(cx)
            .current()
            .map(|o| {
                if !o.matched_text.is_empty() {
                    o.matched_text.clone()
                } else {
                    o.query.clone()
                }
            })
            .unwrap_or_default();
        let ui_tx = self.ui_tx.clone();

        let mut header_left = h_flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("yomichan_rs"),
            )
            .child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(active_profile)),
            );

        if self.pinned {
            header_left = header_left.child(Tag::secondary().small().child("Pinned"));
        }

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(header_left)
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("ext-popup-open-app")
                            .outline()
                            .xsmall()
                            .icon(Icon::new(IconName::ExternalLink))
                            .label("Open App")
                            .on_click(move |_, _, _| {
                                let _ = ui_tx.send(HostUiEvent::OpenSearch {
                                    query: open_query.clone(),
                                    focus: true,
                                });
                            }),
                    )
                    .child(
                        Button::new("ext-popup-close")
                            .xsmall()
                            .ghost()
                            .label("✕")
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ExternalPopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let border = cx.theme().border;
        let header = self.render_header(cx);

        v_flex()
            .id("ext-popup-root")
            .size_full()
            .min_h(px(0.0))
            .p_3()
            .gap_2()
            .rounded_xl()
            .bg(bg)
            .border_1()
            .border_color(border)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered && !this.pinned {
                    this.pinned = true;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if !this.pinned {
                        this.pinned = true;
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(self.results_view.clone()),
            )
    }
}

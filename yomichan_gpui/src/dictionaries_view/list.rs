use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    component::{ActiveTheme, Sizable, h_flex, progress::Progress, v_flex},
    div,
};
use rapidhash::HashMapExt as _;
use yomichan_rs::database::DictionarySummary;
use yomichan_rs::database::dictionary_importer::ImportProgress;

use crate::{DictGroup, FastHashMap};

use super::DictionariesView;
use super::card::{render_dict_card, render_folded_group_card, render_unfolded_group_section};
use super::groups::TopSlot;
use super::header::render_frequency_sorting_section;

/// Renders the live dictionary import progress card when an import is active.
pub fn render_import_progress(
    prog: &ImportProgress,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let label = if prog.dictionary_name.is_empty() {
        prog.stage.clone()
    } else {
        format!(
            "[{}/{}] {} — {}",
            prog.file_index + 1,
            prog.total_files,
            prog.dictionary_name,
            prog.stage
        )
    };

    v_flex()
        .w_full()
        .gap_1p5()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(fg)
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(SharedString::from(format!("{:.0}%", prog.percent))),
                ),
        )
        .child(Progress::new("dict-import-progress").value(prog.percent).small())
        .into_any_element()
}

fn flush_row(list: gpui_kit::Div, pending: &mut Vec<AnyElement>) -> gpui_kit::Div {
    if pending.is_empty() {
        return list;
    }
    let mut row = h_flex().w_full().gap_3();
    let single = pending.len() == 1;
    for el in pending.drain(..) {
        row = row.child(el);
    }
    if single {
        row = row.child(div().flex_1());
    }
    list.child(row)
}

/// Renders the installed dictionaries and persistent collapsible groups in a
/// 2-column grid (with unfolded groups spanning full width) or an empty-state notice.
pub fn render_dict_list(
    view: &DictionariesView,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    // 8px padding keeps expanding -6px outer drag outlines unclipped inside the scroll viewport.
    let mut list = v_flex().w_full().gap_2p5().p_2().pr_3();
    if view.summaries.is_empty() {
        return list
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(secondary)
                    .text_sm()
                    .text_color(muted)
                    .child(
                        "No dictionaries imported yet. Click 'Import .zip' to add Yomitan dictionaries.",
                    ),
            )
            .into_any_element();
    }

    if view.summaries.iter().any(|s| {
        s.counts.term_meta.meta.freq > 0
            && view.enabled_map.get(&s.title).copied().unwrap_or(false)
    }) || view.sort_frequency_dictionary.is_some()
    {
        list = list.child(render_frequency_sorting_section(view, cx));
    }

    let mut summary_map: FastHashMap<&str, (usize, &DictionarySummary)> =
        FastHashMap::with_capacity(view.summaries.len());
    let mut rank_map: FastHashMap<&str, usize> = FastHashMap::with_capacity(view.summaries.len());
    for (idx, summary) in view.summaries.iter().enumerate() {
        summary_map.insert(summary.title.as_str(), (idx, summary));
        rank_map.insert(summary.title.as_str(), idx + 1);
    }

    let group_map: FastHashMap<&str, (usize, &DictGroup)> = view
        .groups
        .iter()
        .enumerate()
        .map(|(idx, g)| (g.id.as_str(), (idx, g)))
        .collect();

    let mut pending_row: Vec<AnyElement> = Vec::with_capacity(2);

    for slot in &view.slots {
        match slot {
            TopSlot::Single(title) => {
                if let Some(&(orig_idx, summary)) = summary_map.get(title.as_str()) {
                    let rank = rank_map.get(title.as_str()).copied().unwrap_or(orig_idx + 1);
                    pending_row.push(render_dict_card(view, orig_idx, summary, None, rank, cx));
                    if pending_row.len() == 2 {
                        list = flush_row(list, &mut pending_row);
                    }
                }
            }
            TopSlot::Group(gid) => {
                if let Some(&(group_idx, group)) = group_map.get(gid.as_str()) {
                    if group.collapsed {
                        pending_row.push(render_folded_group_card(
                            view, group_idx, group, &rank_map, cx,
                        ));
                        if pending_row.len() == 2 {
                            list = flush_row(list, &mut pending_row);
                        }
                    } else {
                        list = flush_row(list, &mut pending_row);
                        list = list.child(render_unfolded_group_section(
                            view,
                            group_idx,
                            group,
                            &summary_map,
                            &rank_map,
                            cx,
                        ));
                    }
                }
            }
        }
    }

    list = flush_row(list, &mut pending_row);
    list.into_any_element()
}

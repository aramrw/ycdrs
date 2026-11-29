use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    component::{ActiveTheme, Sizable, h_flex, progress::Progress, v_flex},
    div,
};
use yomichan_rs::database::dictionary_importer::ImportProgress;

use super::DictionariesView;
use super::card::render_dict_card;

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

/// Renders the 2-column grid of installed dictionaries or an empty-state notice.
pub fn render_dict_list(
    view: &DictionariesView,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let mut list = v_flex().w_full().gap_2().pr_3();
    if view.summaries.is_empty() {
        list = list.child(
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
        );
    } else {
        let summaries = view.summaries.clone();
        for pair in summaries.iter().enumerate().collect::<Vec<_>>().chunks(2) {
            let mut row = h_flex().w_full().gap_2();
            for &(idx, summary) in pair {
                row = row.child(render_dict_card(view, idx, summary, cx));
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            list = list.child(row);
        }
    }

    list.into_any_element()
}

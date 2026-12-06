//! OpenHarmony IMF uses UTF-16 offsets. Keep its native selection/deletion in order with the
//! framework editor's preedit and commit events, which run during the UI pass.
#[cfg(target_env = "ohos")]
use super::{LayerId, PhotocraftApp, current_text, insertion_style};
#[cfg(target_env = "ohos")]
use egui::{Event, ImeEvent};

#[cfg(target_env = "ohos")]
#[derive(Default)]
pub(crate) struct Input {
    pub(super) editor: Option<egui::Id>,
    pending: Option<(String, ImeEvent, Vec<Event>)>,
}

#[cfg(target_env = "ohos")]
pub(crate) fn prepare(app: &mut PhotocraftApp, ctx: &egui::Context, input: &mut egui::RawInput) {
    let focused = input.focused && app.ohos_ime.editor.is_some_and(|id| craft::ui::runtime::focus::is_focused(ctx, id));
    if let Some((session, event, mut tail)) = app.ohos_ime.pending.take() {
        if focused && app.ui.text_edit.as_ref().is_some_and(|ed| ed.session == session) {
            apply(app, event);
        }
        tail.append(&mut input.events);
        input.events = tail;
    }
    let Some(ed) = app.ui.text_edit.as_ref().filter(|_| focused) else { return };
    if let Some(at) = input.events.iter().position(|event| matches!(event, Event::Ime(ImeEvent::Selection { .. } | ImeEvent::DeleteSurroundingUtf16 { .. }))) {
        let tail = input.events.split_off(at + 1);
        if let Some(Event::Ime(event)) = input.events.pop() {
            // Settle any marked text first. The next pass sees the committed document and caret
            // after every preceding event, including a commit delivered in this same batch.
            input.events.push(Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None }));
            app.ohos_ime.pending = Some((ed.session.clone(), event, tail));
            ctx.request_repaint();
        }
    }
}

#[cfg(target_env = "ohos")]
fn apply(app: &mut PhotocraftApp, event: ImeEvent) {
    let Some(ed) = &app.ui.text_edit else { return };
    let Some(text) = current_text(app, LayerId(ed.layer)) else { return };
    let (anchor, caret) = match event {
        ImeEvent::Selection { start, end } => (char_index(&text, start), char_index(&text, end)),
        ImeEvent::DeleteSurroundingUtf16 { before, after } => {
            let (start, end) = delete_range(&text, ed.anchor, ed.caret, before, after);
            if start == end {
                return;
            }
            crate::type_transform::finish(app);
            if !insertion_style::replace(app, start, end, "", craft::text::ui::editor::EditKind::Deleted) {
                return;
            }
            (start, start)
        }
        _ => return,
    };
    if let Some(ed) = app.ui.text_edit.as_mut() {
        (ed.anchor, ed.caret) = (anchor, caret);
    }
}

fn char_index(text: &str, offset: usize) -> usize {
    let mut units = 0;
    text.chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= offset
        })
        .count()
}

fn delete_range(text: &str, anchor: usize, caret: usize, before: usize, after: usize) -> (usize, usize) {
    let n = text.chars().count();
    let (start, end) = (anchor.min(caret).min(n), anchor.max(caret).min(n));
    if start != end {
        return (start, end);
    }
    let byte = super::byte_of(text, start);
    fn covering(chars: impl Iterator<Item = char>, mut units: usize) -> usize {
        chars
            .take_while(|ch| {
                let needed = units != 0;
                units = units.saturating_sub(ch.len_utf16());
                needed
            })
            .count()
    }
    (start - covering(text[..byte].chars().rev(), before), end + covering(text[byte..].chars(), after))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_utf16_offsets_keep_surrogate_pairs_whole() {
        let text = "A😀中文B";
        assert_eq!(char_index(text, 2), 1);
        assert_eq!(char_index(text, 3), 2);
        assert_eq!(delete_range(text, 2, 2, 1, 0), (1, 2));
        assert_eq!(delete_range(text, 1, 1, 0, 1), (1, 2));
        assert_eq!(delete_range(text, 4, 2, 99, 99), (2, 4));
        assert_eq!(delete_range(text, 2, 2, usize::MAX, usize::MAX), (0, 5));
    }
}

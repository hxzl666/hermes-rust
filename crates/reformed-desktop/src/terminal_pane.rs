//! Safe desktop terminal pane renderer with mandatory OSC 52 clipboard sequence stripping (PR M4).

use std::borrow::Cow;

use eframe::egui::{self, RichText, Ui};

use crate::i18n::{t, TextKey};
use crate::palette;

/// Maximum retained output bytes in [`TerminalPaneState::output`] (matches the 256 KiB PTY ring).
pub const TERMINAL_PANE_MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Strips all OSC 52 clipboard escape sequences (`ESC ] 52 ; ... BEL` or `ESC ] 52 ; ... ESC \`,
/// including unterminated OSC 52 tails) so untrusted terminal output can never read or write the
/// host clipboard. Returns a borrowed slice when no OSC 52 prefix is present.
#[must_use]
pub fn strip_osc52_sequences(input: &str) -> Cow<'_, str> {
    if !input.contains("\x1b]52;") {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 4 < bytes.len()
            && bytes[i] == 0x1b
            && bytes[i + 1] == b']'
            && bytes[i + 2] == b'5'
            && bytes[i + 3] == b'2'
            && bytes[i + 4] == b';'
        {
            i += 5;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    i += 1;
                    break;
                }
                if i + 1 < bytes.len() && bytes[i] == 0x1b && bytes[i + 1] == b'\\' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// View state for the embedded desktop terminal pane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalPaneState {
    pub pty_id: Option<String>,
    pub attachment_generation: u64,
    pub since_seq: u64,
    output: String,
    pub truncated: bool,
    pub input_line: String,
    pub unsupported_reason: Option<String>,
    pub last_error: Option<String>,
    pub busy: bool,
}

impl TerminalPaneState {
    /// Returns the currently retained terminal output.
    #[must_use]
    pub fn output(&self) -> &str {
        &self.output
    }

    /// Appends `chunk` to `output` whilst bounding retained text to
    /// [`TERMINAL_PANE_MAX_OUTPUT_BYTES`] on a valid UTF-8 boundary.
    pub fn append_output(&mut self, chunk: &str) {
        self.output.push_str(chunk);
        if self.output.len() > TERMINAL_PANE_MAX_OUTPUT_BYTES {
            let mut cut = self.output.len() - TERMINAL_PANE_MAX_OUTPUT_BYTES;
            while cut < self.output.len() && !self.output.is_char_boundary(cut) {
                cut += 1;
            }
            self.output.drain(..cut);
            self.truncated = true;
        }
    }

    /// Clears all retained terminal output and resets the truncation flag.
    pub fn clear_output(&mut self) {
        self.output.clear();
        self.truncated = false;
    }
}

/// Actions emitted by [`show_terminal_pane`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalPaneAction {
    Open,
    Refresh,
    SendInput(String),
    Detach,
    Close,
}

/// Renders the OSC 52-sanitised monospace terminal pane and returns at most one emitted action.
pub fn show_terminal_pane(
    ui: &mut Ui,
    state: &mut TerminalPaneState,
) -> Option<TerminalPaneAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.heading(t(TextKey::TerminalTitle));
        if let Some(pty_id) = &state.pty_id {
            egui::Frame::new()
                .fill(palette::RHODESIAN_GREEN)
                .corner_radius(4.0)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(crate::tr_fmt!(
                            "已连接 PTY（{pty_id}）",
                            "已連線 PTY（{pty_id}）"
                        ))
                        .color(palette::PLATINUM)
                        .small(),
                    );
                });
        } else if state.unsupported_reason.is_none() {
            ui.label(RichText::new(t(TextKey::TerminalNotOpen)).small());
        }
        if state.busy {
            ui.label(RichText::new(t(TextKey::TerminalBusy)).small());
        }
    });

    if let Some(reason) = &state.unsupported_reason {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.label(crate::tr_fmt!(
                    "终端不可用：{reason}",
                    "終端不可用：{reason}"
                ));
            });
        return None;
    }

    if let Some(err) = &state.last_error {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.label(crate::tr_fmt!("终端错误：{err}", "終端錯誤：{err}"));
            });
    }

    if state.truncated {
        ui.label(RichText::new(t(TextKey::TerminalTruncated)).small());
    }

    ui.horizontal_wrapped(|ui| {
        let open_label = if state.pty_id.is_some() {
            t(TextKey::TerminalReconnect)
        } else {
            t(TextKey::TerminalOpen)
        };
        let open_btn = egui::Button::new(RichText::new(open_label).color(palette::PLATINUM))
            .fill(palette::TYRIAN_PURPLE);
        if ui.add_enabled(!state.busy, open_btn).clicked() {
            action = Some(TerminalPaneAction::Open);
        }
        if ui
            .add_enabled(
                !state.busy && state.pty_id.is_some(),
                egui::Button::new(crate::i18n::select("刷新输出", "重新整理輸出")),
            )
            .clicked()
        {
            action = Some(TerminalPaneAction::Refresh);
        }
        if ui
            .add_enabled(
                !state.output.is_empty(),
                egui::Button::new(crate::i18n::select("清空显示", "清空顯示")),
            )
            .clicked()
        {
            state.clear_output();
        }
    });

    let safe_output = strip_osc52_sequences(&state.output);
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, palette::DARK_GOLD))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("desktop_pty_output")
                .max_height(260.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if safe_output.is_empty() {
                        ui.label(
                            RichText::new(crate::i18n::select(
                                "暂无终端输出。打开终端后可在下方输入命令并发送至本地 PTY。",
                                "暫無終端輸出。開啟終端後可在下方輸入指令並傳送至本機 PTY。",
                            ))
                            .small(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(RichText::new(safe_output.as_ref()).monospace())
                                .selectable(true),
                        );
                    }
                });
        });

    ui.horizontal_wrapped(|ui| {
        let lbl = ui.label(crate::i18n::select("命令输入", "指令輸入"));
        let input_resp = ui
            .text_edit_singleline(&mut state.input_line)
            .labelled_by(lbl.id);
        let send_btn = egui::Button::new(RichText::new(t(TextKey::Send)).color(palette::PLATINUM))
            .fill(palette::TYRIAN_PURPLE);
        let enter_pressed =
            input_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui.add_enabled(!state.busy, send_btn).clicked() || enter_pressed)
            && !state.input_line.is_empty()
        {
            let line = std::mem::take(&mut state.input_line);
            action = Some(TerminalPaneAction::SendInput(format!("{line}\n")));
        }
        if ui
            .add_enabled(
                !state.busy,
                egui::Button::new(crate::i18n::select("分离", "分離")),
            )
            .clicked()
        {
            action = Some(TerminalPaneAction::Detach);
        }
        let close_btn = egui::Button::new(
            RichText::new(crate::i18n::select("关闭", "關閉")).color(palette::PLATINUM),
        )
        .fill(palette::CRIMSON);
        if ui.add_enabled(!state.busy, close_btn).clicked() {
            action = Some(TerminalPaneAction::Close);
        }
    });

    action
}

#[cfg(test)]
mod utf8_truncation_tests {
    use super::*;

    #[test]
    fn append_output_advances_cut_past_multibyte_utf8_boundary() {
        let mut state = TerminalPaneState::default();
        let mut payload = String::from("a");
        payload.push_str(&"é".repeat(TERMINAL_PANE_MAX_OUTPUT_BYTES / 2 + 4));
        payload.push('b');
        state.append_output(&payload);
        assert!(state.truncated);
        assert!(state.output().len() < TERMINAL_PANE_MAX_OUTPUT_BYTES);
        assert!(state.output().ends_with("éb"));
    }
}

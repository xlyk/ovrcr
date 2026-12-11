//! The shared sidebar is the sole conversation list and hit-test geometry.
use super::*;
use crate::dashboard::render::{
    BASE, BLUE, CRUST, GREEN, MAUVE, MUTED, PEACH, SUBTEXT, SURFACE0, SURFACE2, TEAL, TEXT,
    clip_text, compose_row,
};
use ovrcr_protocol::AgentActivity;
use ratatui::style::Color;

struct SidebarStatus {
    glyph: char,
    color: Color,
    label: String,
    right: String,
}

fn elapsed(timestamp: Option<u64>, now: u64) -> String {
    let Some(seconds) = timestamp
        .and_then(|stamp| now.checked_sub(stamp))
        .map(|millis| millis / 1_000)
    else {
        return String::new();
    };
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3_600, (seconds % 3_600) / 60),
    }
}

fn age(timestamp: Option<u64>, now: u64) -> String {
    let Some(seconds) = timestamp
        .and_then(|stamp| now.checked_sub(stamp))
        .map(|millis| millis / 1_000)
    else {
        return String::new();
    };
    match seconds {
        0..60 => format!("{}s", seconds),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

fn format_age(timestamp: Option<u64>, now: u64) -> String {
    let age = age(timestamp, now);
    if age.is_empty() {
        age
    } else {
        format!("last reply {age}")
    }
}

fn setup_failure(error: Option<&str>) -> bool {
    error.is_some_and(|error| {
        error.starts_with("Pi is unavailable;")
            || error.starts_with("No Pi model selected;")
            || error.starts_with("Configured Operator model is unavailable")
    })
}

fn pi_available() -> bool {
    let executable = std::env::var_os("OVRCR_PI_EXECUTABLE").unwrap_or_else(|| "pi".into());
    let path = std::env::var_os("PATH").unwrap_or_default();
    super::super::agents::executable_available(&executable, &path)
}

fn activity(chat: &Chat) -> AgentActivity {
    if chat.submitting || chat.stopping {
        return AgentActivity::Busy;
    }
    match chat.summary.current_turn.as_ref().map(|turn| turn.state) {
        Some(OperatorTurnState::Running) => AgentActivity::Busy,
        Some(_) if !chat.summary.worker_live && !chat.summary.worker_stopped => AgentActivity::Busy,
        Some(OperatorTurnState::Error) => AgentActivity::Error,
        Some(OperatorTurnState::Interrupted) => AgentActivity::WaitingInput,
        Some(OperatorTurnState::Complete) => AgentActivity::ResponseReady,
        None => AgentActivity::Idle,
    }
}

impl Dashboard {
    pub(in crate::dashboard) fn draw_operator_quick_message(&self, frame: &mut Frame<'_>) {
        let Some(quick) = self.operator.quick.as_ref().filter(|quick| quick.visible) else {
            return;
        };
        let outer = frame.area();
        let width = outer.width.min(80);
        let error_rows = u16::from(quick.error.is_some());
        let draft_rows = wrapped_lines(
            display_text(&format!("{} ", quick.text))
                .split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            width.saturating_sub(2),
        )
        .len();
        let height = (draft_rows.clamp(2, 11) as u16 + 5 + error_rows)
            .min(16)
            .min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Quick message · Ctrl-o ")
            .style(Style::default().fg(TEXT()).bg(BASE()))
            .border_style(Style::default().fg(MAUVE()));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if !inner.is_empty() {
            frame.set_cursor_position((inner.x, inner.y));
        }
        if outer.width < 60 || outer.height < 16 {
            frame.render_widget(
                Paragraph::new("Resize to 60×16 · Esc dismisses; work retained"),
                inner,
            );
            return;
        }
        let caption = format!(
            "{} · {}",
            self.operator
                .chat
                .as_ref()
                .map_or_else(|| "Operator · pi".into(), identity),
            context_label(&quick.context)
        );
        frame.render_widget(
            Paragraph::new(clip_text(&caption, usize::from(inner.width)))
                .style(Style::default().fg(super::super::render::SUBTEXT())),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        let editor = Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(3 + error_rows),
        );
        let position = quick.cursor.position(&quick.text);
        let prefix = display_text(&quick.text[..position]);
        let mut text = display_text(&quick.text);
        let editing = quick.phase == QuickPhase::Editing;
        if editing {
            text.insert(prefix.len(), '▏');
        }
        let lines = wrapped_lines(
            text.split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            editor.width,
        );
        let through_cursor = wrapped_lines(
            format!("{prefix}▏")
                .split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            editor.width,
        );
        let row = through_cursor.len().saturating_sub(1);
        let column = through_cursor
            .last()
            .map_or(0, |line| line.width().saturating_sub(1));
        let offset = row
            .saturating_add(1)
            .saturating_sub(usize::from(editor.height));
        frame.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(offset)
                    .take(usize::from(editor.height))
                    .collect::<Vec<_>>(),
            ),
            editor,
        );
        if editing && !editor.is_empty() {
            frame.set_cursor_position((
                editor.x + (column as u16).min(editor.width.saturating_sub(1)),
                editor.y + (row - offset) as u16,
            ));
        }
        if let Some(error) = &quick.error {
            frame.render_widget(
                Paragraph::new(clip_text(error, usize::from(inner.width)))
                    .style(Style::default().fg(super::super::render::RED())),
                Rect::new(inner.x, inner.bottom() - 2, inner.width, 1),
            );
        }
        let hint = match quick.phase {
            QuickPhase::Editing => "Enter Send  Shift-Enter Newline  Ctrl-c Clear  Esc Dismiss",
            QuickPhase::CheckingModels => "Checking Operator models… · Esc Dismiss",
            QuickPhase::Opening => "Opening Operator… · Esc Dismiss",
            QuickPhase::Submitting => "Sending message… · Esc Dismiss",
        };
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().fg(MAUVE())),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
    pub(in crate::dashboard) fn operator_sidebar_busy(&self) -> bool {
        self.settings.operator.sidebar
            && self
                .operator
                .chat
                .as_ref()
                .is_some_and(|chat| activity(chat) == AgentActivity::Busy)
    }
    pub(super) fn capture_operator_setup_for_open(&mut self) {
        if self.operator.chat.is_none() || self.operator.sidebar_setup_unavailable {
            self.operator.sidebar_setup_unavailable = !pi_available();
        }
    }
    fn operator_sidebar_status(&self, now: u64) -> SidebarStatus {
        let setup_failed = setup_failure(self.operator.error.as_deref())
            || self
                .operator
                .chat
                .as_ref()
                .is_some_and(|chat| setup_failure(chat.error.as_deref()));
        let should_check_pi =
            self.operator.chat.is_none() || self.operator.sidebar_setup_unavailable;
        if setup_failed || (should_check_pi && !pi_available()) {
            return SidebarStatus {
                glyph: '−',
                color: PEACH(),
                label: "Not set up".into(),
                right: "run ovrcr operator setup".into(),
            };
        }
        let Some(chat) = &self.operator.chat else {
            if self.operator.visible || self.operator.loading {
                return SidebarStatus {
                    glyph: '·',
                    color: MUTED(),
                    label: "Idle".into(),
                    right: "No replies yet".into(),
                };
            }
            return SidebarStatus {
                glyph: '·',
                color: MUTED(),
                label: "Off".into(),
                right: String::new(),
            };
        };
        if activity(chat) == AgentActivity::Busy {
            let label = if chat.stopping {
                "Stopping"
            } else if chat.submitting {
                "Sending"
            } else {
                "Responding"
            };
            return SidebarStatus {
                glyph: crate::dashboard::status::sidebar_activity_glyph(
                    AgentActivity::Busy,
                    false,
                    now,
                )
                .0,
                color: TEAL(),
                label: label.into(),
                right: elapsed(chat.summary.current_turn_started_unix_ms, now),
            };
        }
        if chat.unread.is_some() {
            return SidebarStatus {
                glyph: '✓',
                color: GREEN(),
                label: "Reply ready · 1 unread".into(),
                right: String::new(),
            };
        }
        let right = format_age(chat.summary.last_reply_unix_ms, now);
        SidebarStatus {
            glyph: '·',
            color: MUTED(),
            label: "Idle".into(),
            right: if right.is_empty() {
                "No replies yet".into()
            } else {
                right
            },
        }
    }
    /// The Operator's own command tile: a bordered two-row surface that does
    /// not read as a project heading or a session row. It deliberately omits
    /// harness, model, keyboard-shortcut and reply-title text.
    pub(in crate::dashboard) fn draw_operator_sidebar(&self, frame: &mut Frame<'_>, now: u64) {
        if !self.settings.operator.sidebar {
            return;
        }
        let area = self.sidebar_rects(frame.area()).operator;
        if area.is_empty() {
            return;
        }
        let width = usize::from(area.width);
        let selected = self.operator.visible;
        let status = self.operator_sidebar_status(now);
        let background = if selected { SURFACE0() } else { CRUST() };
        let identity = Span::styled(
            "Operator",
            Style::default().fg(MAUVE()).add_modifier(Modifier::BOLD),
        );

        if area.height == 1 {
            let compact = compose_row(
                vec![Span::raw(" "), identity],
                Span::raw(" "),
                vec![Span::styled(
                    format!("{} {}", status.glyph, status.label),
                    Style::default().fg(status.color),
                )],
                width,
                false,
            );
            frame.render_widget(
                Paragraph::new(compact).style(Style::default().fg(TEXT()).bg(background)),
                area,
            );
            return;
        }

        // A two-row border box needs four rows. Intermediate heights only occur
        // while a caller is shrinking; keep them readable without a border.
        if area.height < 4 {
            frame.render_widget(
                Block::default().style(Style::default().bg(background)),
                area,
            );
            let title = compose_row(
                vec![Span::raw(" "), identity],
                Span::raw(" "),
                Vec::new(),
                width,
                false,
            );
            frame.render_widget(
                Paragraph::new(title).style(Style::default().fg(TEXT()).bg(background)),
                Rect::new(area.x, area.y, area.width, 1),
            );
            if area.height >= 2 {
                let right = if status.right.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        format!("{} ", status.right),
                        Style::default().fg(SUBTEXT()),
                    )]
                };
                let status_line = compose_row(
                    vec![
                        Span::styled(status.glyph.to_string(), Style::default().fg(status.color)),
                        Span::raw(" "),
                        Span::styled(status.label.clone(), Style::default().fg(status.color)),
                    ],
                    Span::raw(" "),
                    right,
                    width,
                    false,
                );
                frame.render_widget(
                    Paragraph::new(status_line).style(Style::default().fg(TEXT()).bg(background)),
                    Rect::new(area.x, area.y + 1, area.width, 1),
                );
            }
            return;
        }

        let border = if selected {
            MAUVE()
        } else if status.color == MUTED() {
            SURFACE2()
        } else {
            status.color
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(ratatui::symbols::border::THICK)
            .border_style(Style::default().fg(border))
            .style(Style::default().bg(background));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.height < 2 {
            return;
        }
        let title = compose_row(
            vec![Span::raw(" "), identity],
            Span::raw(" "),
            Vec::new(),
            usize::from(inner.width),
            false,
        );
        frame.render_widget(
            Paragraph::new(title).style(Style::default().fg(TEXT()).bg(background)),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        let right = if status.right.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(
                status.right.clone(),
                Style::default().fg(SUBTEXT()),
            )]
        };
        let status_line = compose_row(
            vec![
                Span::styled(status.glyph.to_string(), Style::default().fg(status.color)),
                Span::raw(" "),
                Span::styled(status.label.clone(), Style::default().fg(status.color)),
            ],
            Span::raw(" "),
            right,
            usize::from(inner.width),
            false,
        );
        frame.render_widget(
            Paragraph::new(status_line).style(Style::default().fg(TEXT()).bg(background)),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );
    }

    pub(super) fn operator_sidebar_mouse(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
    ) -> Option<DashboardAction> {
        if !self.settings.operator.sidebar {
            return None;
        }
        let rect = self.sidebar_rects(area).operator;
        if rect.is_empty() || mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        let point = ratatui::layout::Position::new(mouse.column, mouse.row);
        if !rect.contains(point) {
            return None;
        }
        Some(self.open_operator())
    }
}

/// One source for draw, input, cursor and review geometry.
#[derive(Clone, Copy)]
pub(super) struct OperatorLayout {
    pub header: Rect,
    pub transcript: Rect,
    pub context: Rect,
    pub composer: Rect,
    pub top_rule: Rect,
    pub bottom_rule: Rect,
}

pub(super) type Anchor = (u64, usize, usize);

#[derive(Clone, Copy)]
pub(super) struct TranscriptEntry {
    pub(super) ordinal: u64,
    pub(super) expanded: bool,
}

#[derive(Clone)]
pub(super) struct TranscriptRow {
    pub(super) line: Line<'static>,
    pub(super) anchor: Option<Anchor>,
    pub(super) entry: Option<TranscriptEntry>,
}

/// Everything the journal rows are built from. Scrolling, focus moves and
/// spinner frames leave it unchanged, so they reuse the wrapped rows.
#[derive(PartialEq)]
pub(super) struct RowsKey {
    width: u16,
    // The journal is append-only, so its length and tail identify its content.
    messages: usize,
    tail: Option<u64>,
    expanded: BTreeMap<u64, bool>,
    workdir: Option<std::path::PathBuf>,
    current: Option<(OperatorTurnId, OperatorTurnState)>,
    unread: Option<OperatorTurnId>,
    theme: crate::theme::ThemeTokens,
}

#[cfg(test)]
thread_local! {
    pub(super) static ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Retain each grapheme's style and logical byte position through wrapping.
fn wrapped_rows(lines: Vec<Line<'static>>, width: u16) -> Vec<(Line<'static>, (usize, usize))> {
    let width = usize::from(width.max(1));
    let mut rows = Vec::new();
    for (index, line) in lines.into_iter().enumerate() {
        let mut spans = Vec::new();
        let mut used = 0;
        let mut byte = 0;
        let mut start = 0;
        for span in &line.spans {
            for grapheme in span.styled_graphemes(line.style) {
                let cells = grapheme.symbol.width();
                if used + cells > width && !spans.is_empty() {
                    rows.push((Line::from(std::mem::take(&mut spans)), (index, start)));
                    used = 0;
                    start = byte;
                }
                // One span per style run, not per grapheme: rows stay cheap to
                // build, clone and draw.
                match spans.last_mut() {
                    Some(Span { content, style }) if *style == grapheme.style => {
                        content.to_mut().push_str(grapheme.symbol);
                    }
                    _ => spans.push(Span::styled(grapheme.symbol.to_owned(), grapheme.style)),
                }
                used += cells;
                byte += grapheme.symbol.len();
            }
        }
        rows.push((Line::from(spans), (index, start)));
    }
    rows
}
pub(super) fn wrapped_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    wrapped_rows(lines, width)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

pub(super) fn transcript_rows(chat: &Chat, width: u16, now_unix_ms: u64) -> Vec<TranscriptRow> {
    let key = RowsKey {
        width,
        messages: chat.messages.len(),
        tail: chat.messages.last().map(|message| message.ordinal),
        expanded: chat.expanded.clone(),
        workdir: chat.workdir.clone(),
        current: chat
            .summary
            .current_turn
            .as_ref()
            .map(|turn| (turn.identity.turn, turn.state)),
        unread: chat.unread,
        theme: crate::theme::active(),
    };
    let mut cache = chat.rows.borrow_mut();
    if cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
        #[cfg(test)]
        ROW_BUILDS.with(|builds| builds.set(builds.get() + 1));
        *cache = Some((key, super::feed::feed_rows(chat, width)));
    }
    // ponytail: clones every cached row per call and rebuilds the feed on
    // append. Only open entries are wrapped, so both stay small; cache per
    // entry if a journal ever holds thousands of open ones.
    let mut rows = cache
        .as_ref()
        .map_or_else(Vec::new, |(_, rows)| rows.clone());
    drop(cache);
    if let Some(activity) = conversation_activity(chat) {
        if rows.last().is_some_and(|row| {
            row.anchor
                .is_some_and(|anchor| anchor.1 == super::feed::GAP)
        }) {
            rows.pop();
        }
        let (glyph, color) =
            super::super::status::sidebar_activity_glyph(AgentActivity::Busy, false, now_unix_ms);
        let label = if activity.animated {
            format!("{glyph} {}", activity.label)
        } else {
            activity.label
        };
        rows.push(TranscriptRow {
            line: Line::from(vec![
                Span::styled(
                    "▌   ",
                    Style::default().fg(if activity.animated {
                        BLUE()
                    } else {
                        SURFACE2()
                    }),
                ),
                Span::styled(
                    clip_text(&label, usize::from(width.saturating_sub(4))),
                    Style::default().fg(if activity.animated {
                        color
                    } else {
                        super::super::render::SUBTEXT()
                    }),
                ),
            ]),
            anchor: None,
            entry: None,
        });
    }
    rows
}
/// Blank rows above a feed shorter than its viewport.
pub(super) fn transcript_pad(rows: usize, height: usize) -> usize {
    height.saturating_sub(rows)
}
pub(super) fn transcript_offset(chat: &Chat, rows: &[TranscriptRow], height: usize) -> usize {
    if !chat.follow
        && let Some(anchor) = chat.anchor
    {
        rows.iter()
            .rposition(|row| row.anchor.is_some_and(|start| start <= anchor))
            .unwrap_or(0)
    } else {
        rows.len()
            .saturating_sub(height)
            .saturating_sub(chat.scroll)
    }
}
fn context_caption(context: &OperatorContext, width: u16) -> String {
    let suffix = match (context.session, context.run) {
        (Some(session), Some(run)) => format!(" / #{} run {}", session.0, run.0),
        _ => String::new(),
    };
    let mut label = context.clone();
    label.session = None;
    label.run = None;
    format!(
        "{}{}",
        clip_text(
            &format!("Managing {}", context_label(&label)),
            usize::from(width).saturating_sub(suffix.width())
        ),
        suffix
    )
}
impl Dashboard {
    pub(super) fn operator_layout(&self, area: Rect) -> OperatorLayout {
        let body = content_area(self, area);
        let draft = self
            .operator
            .chat
            .as_ref()
            .map_or("", |chat| chat.draft.as_str());
        // Reserve the cursor cell too, so an exactly full final row remains editable.
        let draft_rows = wrapped_lines(
            display_text(&format!("{draft} "))
                .split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            body.width.saturating_sub(4),
        )
        .len();
        let height = (draft_rows.clamp(2, usize::from((body.height / 3).clamp(2, 6))) as u16)
            .min(body.height.saturating_sub(5));
        let title_width = self.operator.chat.as_ref().map_or(0, |chat| {
            format!("{} · {}", identity(chat), status(chat)).width()
        });
        let controls_width = self.operator_reasoning_label().width()
            + 13
            + if self.operator_stop_available() {
                13
            } else {
                0
            };
        let header = Rect::new(
            body.x,
            body.y,
            body.width,
            body.height.min(
                if body.width >= 50 && title_width + controls_width > usize::from(body.width) {
                    2
                } else {
                    1
                },
            ),
        );
        let composer = Rect::new(
            body.x.saturating_add(3),
            body.bottom().saturating_sub(height + 1),
            body.width.saturating_sub(4),
            height,
        );
        let top_rule = Rect::new(
            body.x + 1,
            composer.y.saturating_sub(1),
            body.width.saturating_sub(2),
            1,
        );
        let bottom_rule = Rect::new(
            body.x + 1,
            composer.bottom(),
            body.width.saturating_sub(2),
            1,
        );
        let context = Rect::new(
            body.x + 1,
            top_rule.y.saturating_sub(1),
            body.width.saturating_sub(2),
            1.min(body.height),
        );
        let transcript = Rect::new(
            body.x,
            header.bottom(),
            body.width,
            context.y.saturating_sub(header.bottom()),
        );
        OperatorLayout {
            header,
            transcript,
            context,
            composer,
            top_rule,
            bottom_rule,
        }
    }
    pub(super) fn draw_operator_conversation(
        &self,
        frame: &mut Frame<'_>,
        chat: &Chat,
        now_unix_ms: u64,
    ) {
        let layout = self.operator_layout(frame.area());
        let stop = (!chat.summary.worker_live && !chat.summary.worker_stopped)
            || chat
                .summary
                .current_turn
                .as_ref()
                .is_some_and(|turn| turn.state == OperatorTurnState::Running);
        let reasoning = self.operator_reasoning_rect(layout.header);
        let title_width = if layout.header.height > 1 {
            layout.header.width
        } else {
            reasoning.x.saturating_sub(layout.header.x)
        };
        let title = format!("{} · {}", identity(chat), status(chat));
        frame.render_widget(
            Paragraph::new(clip_text(&title, title_width as usize))
                .style(Style::default().fg(super::super::render::SUBTEXT())),
            layout.header,
        );
        if stop {
            frame.render_widget(
                Paragraph::new("[Stop Ctrl-x]").style(Style::default().fg(MAUVE())),
                stop_rect(layout.header),
            );
        }
        let suffix = " ▾ Ctrl-t]";
        let label = clip_text(
            &self.operator_reasoning_label(),
            usize::from(reasoning.width).saturating_sub(suffix.width() + 1),
        );
        frame.render_widget(
            Paragraph::new(format!("[{label}{suffix}")).style(Style::default().fg(MAUVE())),
            reasoning,
        );
        let rows = transcript_rows(chat, layout.transcript.width, now_unix_ms);
        let height = layout.transcript.height as usize;
        let offset = transcript_offset(chat, &rows, height);
        // A short feed sits against the composer, not the header.
        let pad = transcript_pad(rows.len(), height);
        let lines: Vec<_> = std::iter::repeat_n(Line::default(), pad)
            .chain(rows.into_iter().skip(offset).take(height).map(|row| {
                if self.operator.transcript_focus
                    && row
                        .entry
                        .is_some_and(|entry| chat.entry_focus == Some(entry.ordinal))
                {
                    row.line.style(Style::default().bg(SURFACE0()))
                } else {
                    row.line
                }
            }))
            .collect();
        frame.render_widget(Paragraph::new(lines), layout.transcript);
        let error = chat.error.as_deref().or(self.operator.error.as_deref());
        let notice = chat.notice.as_deref();
        let context = layout.context;
        let (caption, fg) = if let Some(error) = error {
            (display_text(error), super::super::render::RED())
        } else if let Some(notice) = notice {
            (display_text(notice), GREEN())
        } else {
            (context_caption(&chat.context, context.width), BLUE())
        };
        frame.render_widget(
            Paragraph::new(caption).style(Style::default().fg(fg)),
            context,
        );
        for (area, color) in [(layout.top_rule, MAUVE()), (layout.bottom_rule, SURFACE2())] {
            frame.render_widget(
                Paragraph::new("─".repeat(usize::from(area.width)))
                    .style(Style::default().fg(color)),
                area,
            );
        }
        let focused = self.operator.editing && !self.operator.transcript_focus;
        frame.render_widget(
            Paragraph::new(if focused { ">" } else { "·" }).style(Style::default().fg(MAUVE())),
            Rect::new(layout.composer.x.saturating_sub(2), layout.composer.y, 1, 1),
        );
        let position = chat.cursor.position(&chat.draft);
        let prefix = display_text(&chat.draft[..position]);
        let mut draft = display_text(&chat.draft);
        // A styled visible caret complements the real terminal cursor for headless capture.
        if focused {
            draft.insert(prefix.len(), '▏');
        }
        let lines = wrapped_lines(
            draft
                .split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            layout.composer.width,
        );
        let through_cursor = wrapped_lines(
            format!("{prefix}▏")
                .split('\n')
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
            layout.composer.width,
        );
        let row = through_cursor.len().saturating_sub(1);
        let column = through_cursor
            .last()
            .map_or(0, |line| line.width().saturating_sub(1));
        let offset = row
            .saturating_add(1)
            .saturating_sub(layout.composer.height as usize);
        frame.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(offset)
                    .take(layout.composer.height as usize)
                    .collect::<Vec<_>>(),
            ),
            layout.composer,
        );
        if focused && !layout.composer.is_empty() {
            frame.set_cursor_position((
                layout.composer.x + column as u16,
                layout.composer.y + row.saturating_sub(offset) as u16,
            ));
        }
        self.draw_operator_slash_menu(frame, &layout);
        self.draw_operator_reasoning_picker(frame);
        self.draw_operator_provider_picker(frame);
        self.draw_operator_model_picker(frame);
        self.draw_operator_skills(frame);
        self.draw_operator_session_modal(frame);
        self.draw_operator_tree_modal(frame);
    }

    fn draw_operator_slash_menu(&self, frame: &mut Frame<'_>, layout: &OperatorLayout) {
        let specs = self.operator_slash_menu_specs();
        if specs.is_empty() {
            return;
        }
        let available_height = layout.top_rule.y.saturating_sub(layout.header.bottom());
        if available_height == 0 || layout.top_rule.width < 12 {
            return;
        }
        let width = layout.top_rule.width.min(76);
        let selected = self
            .operator
            .slash_selected
            .min(specs.len().saturating_sub(1));
        let usage_col = specs
            .iter()
            .map(|spec| spec.usage.width())
            .max()
            .unwrap_or(0)
            + 2;
        let bordered = available_height >= 3;
        let height = if bordered {
            (specs.len() as u16 + 2).min(available_height)
        } else {
            (specs.len() as u16).min(available_height)
        };
        let inner_height = usize::from(if bordered {
            height.saturating_sub(2)
        } else {
            height
        })
        .max(1);
        let inner_width = usize::from(if bordered {
            width.saturating_sub(2)
        } else {
            width
        });
        let start = selected.saturating_add(1).saturating_sub(inner_height);
        let lines: Vec<Line<'static>> = specs
            .iter()
            .enumerate()
            .skip(start)
            .take(inner_height)
            .map(|(index, spec)| {
                let active = index == selected;
                let row_bg = if active { SURFACE2() } else { BASE() };
                let pad = usage_col.saturating_sub(spec.usage.width());
                let left = format!(" {}{}", spec.usage, " ".repeat(pad));
                let desc_room = inner_width.saturating_sub(left.width());
                let desc = clip_text(spec.description, desc_room);
                let tail_pad = inner_width.saturating_sub(left.width() + desc.width());
                Line::from(vec![
                    Span::styled(
                        clip_text(&left, inner_width),
                        Style::default()
                            .fg(if active { TEXT() } else { MAUVE() })
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{desc}{}", " ".repeat(tail_pad)),
                        Style::default()
                            .fg(if active { TEXT() } else { SUBTEXT() })
                            .bg(row_bg),
                    ),
                ])
            })
            .collect();
        let area = Rect::new(
            layout.top_rule.x,
            layout.top_rule.y.saturating_sub(height),
            width,
            height,
        );
        frame.render_widget(Clear, area);
        let paragraph = Paragraph::new(lines).style(Style::default().fg(TEXT()).bg(BASE()));
        if bordered {
            frame.render_widget(
                paragraph.block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Slash commands · ↑↓ Tab Enter Esc ")
                        .style(Style::default().fg(TEXT()).bg(BASE()))
                        .border_style(Style::default().fg(MAUVE())),
                ),
                area,
            );
        } else {
            frame.render_widget(paragraph, area);
        }
    }

    fn draw_operator_reasoning_picker(&self, frame: &mut Frame<'_>) {
        let Some(picker) = self.operator.reasoning_picker() else {
            return;
        };
        let outer = frame.area();
        let chat = self.operator.chat.as_ref();
        let state = chat.and_then(|chat| chat.summary.reasoning.as_ref());
        let model = chat
            .and_then(|chat| chat.summary.model.as_ref())
            .map_or("model unknown", |model| model.id.as_str());
        let width = outer.width.min(56);
        let unsupported = if let Some(state) = state {
            let names: Vec<_> = ThinkingLevel::ALL
                .into_iter()
                .skip(1)
                .filter(|level| !state.available.contains(level))
                .map(ThinkingLevel::as_str)
                .collect();
            if names.is_empty() {
                "All levels offered".into()
            } else {
                format!("not offered: {}", names.join(", "))
            }
        } else {
            "Supported levels available after the first turn".into()
        };
        let mut lines: Vec<Line<'static>> = picker
            .choices
            .iter()
            .enumerate()
            .map(|(index, level)| {
                let tick = if state.is_some_and(|state| state.level == *level) {
                    "✓"
                } else {
                    " "
                };
                let label = if *level == ThinkingLevel::Default {
                    "default (Pi's choice)"
                } else {
                    level.as_str()
                };
                Line::raw(format!("{tick} {label}")).style(if index == picker.selected {
                    Style::default().fg(TEXT()).bg(SURFACE2())
                } else {
                    Style::default().fg(TEXT())
                })
            })
            .collect();
        lines.extend(wrapped_lines(
            vec![Line::raw(unsupported)],
            width.saturating_sub(2),
        ));
        for line in super::super::keymap::operator_overlay_footer_lines(
            self,
            usize::from(width.saturating_sub(2)),
        ) {
            lines.push(Line::raw(line).style(Style::default().fg(MAUVE())));
        }
        let height = (lines.len() as u16 + 2).min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Reasoning · {} ", display_text(model)))
                    .style(Style::default().fg(TEXT()).bg(BASE()))
                    .border_style(Style::default().fg(MAUVE())),
            ),
            area,
        );
    }

    fn draw_operator_session_modal(&self, frame: &mut Frame<'_>) {
        let Some(modal) = self.operator.session_modal() else {
            return;
        };
        let outer = frame.area();
        let width = outer.width.min(82);
        let inner_width = width.saturating_sub(2);
        let field = |label: &'static str, value: String| -> Line<'static> {
            Line::from(vec![
                Span::styled(format!(" {label:<16}"), Style::default().fg(SUBTEXT())),
                Span::styled(display_text(&value), Style::default().fg(TEXT())),
            ])
        };
        let mut lines: Vec<Line<'static>> = match modal {
            SessionModal::Loading => vec![
                Line::raw(" Loading Operator session details…")
                    .style(Style::default().fg(SUBTEXT())),
            ],
            SessionModal::Loaded(info) => {
                let pi_session = info
                    .pi_session_id
                    .as_deref()
                    .map_or_else(|| "none".to_owned(), ToOwned::to_owned);
                let checkpoint = info
                    .checkpoint_turn
                    .map_or_else(|| "none".to_owned(), |turn| format!("turn #{}", turn.0));
                let active_model = info.active_model.as_ref().map_or_else(
                    || "none yet".to_owned(),
                    |m| format!("{}/{}", m.provider, m.id),
                );
                let configured_model = info
                    .configured_model
                    .as_deref()
                    .map_or_else(|| "harness default".to_owned(), ToOwned::to_owned);
                let reasoning = match &info.reasoning {
                    Some(r) => format!(
                        "{} (configured: {})",
                        r.level.as_str(),
                        info.configured_thinking_level.as_str()
                    ),
                    None => format!(
                        "— (configured: {})",
                        info.configured_thinking_level.as_str()
                    ),
                };
                let context_occupancy = match (
                    info.context_window.used_tokens,
                    info.context_window.capacity_tokens,
                ) {
                    (Some(used), Some(capacity)) if capacity > 0 => {
                        let pct = (used as f64 * 100.0) / (capacity as f64);
                        format!(
                            "{} / {} tokens ({pct:.1}%)",
                            format_count(used),
                            format_count(capacity)
                        )
                    }
                    (Some(used), _) => format!("{} tokens (capacity unknown)", format_count(used)),
                    (None, Some(capacity)) if capacity > 0 => {
                        format!("0 / {} tokens (0.0%)", format_count(capacity))
                    }
                    _ => "none yet".into(),
                };
                let branched = info.branch_turns != info.completed_turns
                    || info.epoch_total_messages != info.total_messages
                    || info.epoch_tool_calls != info.tool_calls
                    || info.epoch_tool_results != info.tool_results;
                let turns_value = if branched {
                    format!(
                        "{} on branch · {} total ({} completed)",
                        format_count(info.branch_turns),
                        format_count(info.turns),
                        format_count(info.completed_turns)
                    )
                } else {
                    format!(
                        "{} total ({} completed)",
                        format_count(info.turns),
                        format_count(info.completed_turns)
                    )
                };
                let messages_value = if branched {
                    format!(
                        "{} on branch ({} user · {} assistant) · {} in epoch",
                        format_count(info.total_messages),
                        format_count(info.user_messages),
                        format_count(info.assistant_messages),
                        format_count(info.epoch_total_messages)
                    )
                } else {
                    format!(
                        "{} total ({} user · {} assistant)",
                        format_count(info.total_messages),
                        format_count(info.user_messages),
                        format_count(info.assistant_messages)
                    )
                };
                let tools_value = if branched {
                    format!(
                        "{} calls · {} results on branch · {} calls · {} results in epoch",
                        format_count(info.tool_calls),
                        format_count(info.tool_results),
                        format_count(info.epoch_tool_calls),
                        format_count(info.epoch_tool_results)
                    )
                } else {
                    format!(
                        "{} calls · {} results",
                        format_count(info.tool_calls),
                        format_count(info.tool_results)
                    )
                };
                let rows = vec![
                    field(
                        "Identities",
                        format!(
                            "conversation #{} · session #{} · run {}",
                            info.conversation.0, info.session.0, info.run.0
                        ),
                    ),
                    field(
                        "Epoch & Pi",
                        format!(
                            "epoch {} · pi {} · checkpoint {}",
                            info.session_epoch, pi_session, checkpoint
                        ),
                    ),
                    field("Active model", active_model),
                    field("Configured", configured_model),
                    field("Reasoning", reasoning),
                    field("Turns", turns_value),
                    field("Messages", messages_value),
                    field("Tools", tools_value),
                    field(
                        "Tokens",
                        format!(
                            "{} total (in {} · out {})",
                            format_count(info.tokens.total),
                            format_count(info.tokens.input),
                            format_count(info.tokens.output)
                        ),
                    ),
                    field(
                        "Cache tokens",
                        format!(
                            "read {} · write {}",
                            format_count(info.tokens.cache_read),
                            format_count(info.tokens.cache_write)
                        ),
                    ),
                    field("Cost", format_cost_usd_nanos(info.cost_usd_nanos)),
                    field("Context window", context_occupancy),
                ];
                wrapped_lines(rows, inner_width)
            }
        };
        lines.push(Line::default());
        for line in super::super::keymap::operator_overlay_footer_lines(
            self,
            usize::from(inner_width.saturating_sub(1)),
        ) {
            lines.push(Line::raw(format!(" {line}")).style(Style::default().fg(MAUVE())));
        }
        let height = (lines.len() as u16 + 2).min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Operator session · /session ")
                    .style(Style::default().fg(TEXT()).bg(BASE()))
                    .border_style(Style::default().fg(MAUVE())),
            ),
            area,
        );
    }

    fn draw_operator_provider_picker(&self, frame: &mut Frame<'_>) {
        let Some(picker) = self.operator.provider_picker() else {
            return;
        };
        let outer = frame.area();
        if outer.width < 20 || outer.height < 6 {
            return;
        }
        let width = outer.width.min(72);
        let inner_width = usize::from(width.saturating_sub(2));
        let active_provider = self
            .settings
            .operator
            .model
            .as_deref()
            .and_then(|m| m.split_once('/').map(|(p, _)| p));
        let title_status = active_provider.unwrap_or("Harness default");

        let pos = picker.cursor.position(&picker.query);
        let before = display_text(&picker.query[..pos]);
        let after = display_text(&picker.query[pos..]);
        let filter_prefix = "Filter: ";
        let filter_room = inner_width.saturating_sub(filter_prefix.width() + 1);
        let filter_text = format!("{before}▏{after}");
        let mut lines: Vec<Line<'static>> = vec![Line::from(vec![
            Span::styled(
                filter_prefix,
                Style::default().fg(MAUVE()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                clip_text(&filter_text, filter_room.max(1)),
                Style::default().fg(TEXT()),
            ),
        ])];

        let filtered = picker.filtered_rows();
        let selected = picker.selected.min(filtered.len().saturating_sub(1));
        let max_list_rows = usize::from(outer.height.saturating_sub(6)).clamp(1, 12);

        if filtered.is_empty() {
            let empty_msg = format!(
                "No Operator providers match \"{}\".",
                display_text(picker.query.trim())
            );
            lines.extend(wrapped_lines(
                vec![Line::styled(empty_msg, Style::default().fg(PEACH()))],
                width.saturating_sub(2),
            ));
        } else {
            let start = selected.saturating_add(1).saturating_sub(max_list_rows);
            for (index, &row_idx) in filtered.iter().enumerate().skip(start).take(max_list_rows) {
                let row = &picker.rows[row_idx];
                let tick = if active_provider == Some(row.provider.as_str()) {
                    "✓"
                } else {
                    " "
                };
                let label_suffix = row
                    .display_label
                    .map_or_else(String::new, |label| format!(" · {label}"));
                let body = if row.configured {
                    let noun = if row.model_count == 1 {
                        "model"
                    } else {
                        "models"
                    };
                    let remembered = row
                        .remembered_model
                        .as_deref()
                        .map_or_else(String::new, |id| format!(" · {}", display_text(id)));
                    format!(
                        "{tick} {}{} · {} {noun}{remembered}",
                        display_text(&row.provider),
                        label_suffix,
                        row.model_count
                    )
                } else {
                    format!(
                        "  {}{} · ovrcr operator auth set {}",
                        display_text(&row.provider),
                        label_suffix,
                        display_text(&row.provider)
                    )
                };
                let row_text = clip_text(&body, inner_width);
                let pad = inner_width.saturating_sub(row_text.width());
                let style = if index == selected {
                    Style::default().fg(TEXT()).bg(SURFACE2())
                } else if row.configured {
                    Style::default().fg(TEXT())
                } else {
                    Style::default().fg(SUBTEXT())
                };
                lines.push(Line::raw(format!("{row_text}{}", " ".repeat(pad))).style(style));
            }
        }

        for line in super::super::keymap::operator_overlay_footer_lines(
            self,
            usize::from(width.saturating_sub(2)),
        ) {
            lines.push(Line::raw(line).style(Style::default().fg(MAUVE())));
        }
        let height = (lines.len() as u16 + 2).min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        let title_room = usize::from(width.saturating_sub(25)).max(8);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " Operator provider · {} ",
                        clip_text(&display_text(title_status), title_room)
                    ))
                    .style(Style::default().fg(TEXT()).bg(BASE()))
                    .border_style(Style::default().fg(MAUVE())),
            ),
            area,
        );
        if area.height >= 3 && area.width >= 12 {
            let cursor_col = (filter_prefix.width() + before.width())
                .min(usize::from(area.width.saturating_sub(3))) as u16;
            frame.set_cursor_position((area.x + 1 + cursor_col, area.y + 1));
        }
    }

    fn draw_operator_model_picker(&self, frame: &mut Frame<'_>) {
        let Some(picker) = self.operator.model_picker() else {
            return;
        };
        let outer = frame.area();
        if outer.width < 20 || outer.height < 6 {
            return;
        }
        let width = outer.width.min(72);
        let inner_width = usize::from(width.saturating_sub(2));
        let active = self.settings.operator.model.as_deref();
        let configured = active.unwrap_or("Harness default");

        let pos = picker.cursor.position(&picker.query);
        let before = display_text(&picker.query[..pos]);
        let after = display_text(&picker.query[pos..]);
        let filter_prefix = "Filter: ";
        let filter_room = inner_width.saturating_sub(filter_prefix.width() + 1);
        let filter_text = format!("{before}▏{after}");
        let mut lines: Vec<Line<'static>> = vec![Line::from(vec![
            Span::styled(
                filter_prefix,
                Style::default().fg(MAUVE()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                clip_text(&filter_text, filter_room.max(1)),
                Style::default().fg(TEXT()),
            ),
        ])];

        let (filtered, visual_rows, selected_visual) = picker.visual_rows();
        let selected = picker.selected.min(filtered.len().saturating_sub(1));
        let max_list_rows = usize::from(outer.height.saturating_sub(6)).clamp(1, 12);

        if filtered.is_empty() {
            let empty_msg = if picker.entries.is_empty() {
                EMPTY_MODEL_CATALOG_NOTICE.to_owned()
            } else {
                format!(
                    "No Operator models match \"{}\".",
                    display_text(picker.query.trim())
                )
            };
            lines.extend(wrapped_lines(
                vec![Line::styled(empty_msg, Style::default().fg(PEACH()))],
                width.saturating_sub(2),
            ));
        } else {
            let mut start = selected_visual
                .saturating_add(1)
                .saturating_sub(max_list_rows);
            if start == selected_visual
                && selected_visual > 0
                && max_list_rows >= 2
                && matches!(
                    visual_rows[selected_visual - 1],
                    ModelPickerRow::Header { .. }
                )
            {
                start -= 1;
            }
            for row in visual_rows.iter().skip(start).take(max_list_rows) {
                match *row {
                    ModelPickerRow::Header { provider, label } => {
                        let header = match label {
                            Some(label) => format!(" ── {} ({label}) ", display_text(provider)),
                            None => format!(" ── {} ", display_text(provider)),
                        };
                        let row_text = clip_text(&header, inner_width);
                        let pad = inner_width.saturating_sub(row_text.width());
                        lines
                            .push(Line::raw(format!("{row_text}{}", " ".repeat(pad))).style(
                                Style::default().fg(SUBTEXT()).add_modifier(Modifier::BOLD),
                            ));
                    }
                    ModelPickerRow::Choice {
                        choice_index,
                        choice,
                    } => {
                        let tick = if picker.choice_is_active(choice, active) {
                            "✓"
                        } else {
                            " "
                        };
                        let label = match choice {
                            ModelChoice::HarnessDefault => {
                                "Harness default (Pi profile default)".into()
                            }
                            ModelChoice::Catalog(idx) => {
                                let entry = &picker.entries[idx];
                                let full = display_text(&entry.full_id());
                                match entry.name.as_deref() {
                                    Some(name) if !name.is_empty() && name != entry.id => {
                                        format!("{full} · {}", display_text(name))
                                    }
                                    _ => full,
                                }
                            }
                        };
                        let row_text = clip_text(&format!("{tick} {label}"), inner_width);
                        let pad = inner_width.saturating_sub(row_text.width());
                        lines.push(Line::raw(format!("{row_text}{}", " ".repeat(pad))).style(
                            if choice_index == selected {
                                Style::default().fg(TEXT()).bg(SURFACE2())
                            } else {
                                Style::default().fg(TEXT())
                            },
                        ));
                    }
                }
            }
            if picker.entries.is_empty() {
                lines.extend(wrapped_lines(
                    vec![Line::styled(
                        EMPTY_MODEL_CATALOG_NOTICE,
                        Style::default().fg(PEACH()),
                    )],
                    width.saturating_sub(2),
                ));
            }
        }

        for line in super::super::keymap::operator_overlay_footer_lines(
            self,
            usize::from(width.saturating_sub(2)),
        ) {
            lines.push(Line::raw(line).style(Style::default().fg(MAUVE())));
        }
        let height = (lines.len() as u16 + 2).min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        let title_room = usize::from(width.saturating_sub(22)).max(8);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " Operator model · {} ",
                        clip_text(&display_text(configured), title_room)
                    ))
                    .style(Style::default().fg(TEXT()).bg(BASE()))
                    .border_style(Style::default().fg(MAUVE())),
            ),
            area,
        );
        if area.height >= 3 && area.width >= 12 {
            let cursor_col = (filter_prefix.width() + before.width())
                .min(usize::from(area.width.saturating_sub(3))) as u16;
            frame.set_cursor_position((area.x + 1 + cursor_col, area.y + 1));
        }
    }

    fn draw_operator_tree_modal(&self, frame: &mut Frame<'_>) {
        let Some(modal) = self.operator.tree_modal() else {
            return;
        };
        let outer = frame.area();
        if outer.width < 24 || outer.height < 6 {
            return;
        }
        let width = outer.width.min(92);
        let inner_width = usize::from(width.saturating_sub(2));
        let footer_lines = super::super::keymap::operator_overlay_footer_lines(self, inner_width);

        let (lines, title, modal_cursor) = match modal {
            TreeModal::Loading => {
                let mut rows = vec![
                    Line::raw(" Loading Operator session tree…")
                        .style(Style::default().fg(SUBTEXT())),
                    Line::default(),
                ];
                for line in footer_lines {
                    rows.push(Line::raw(format!(" {line}")).style(Style::default().fg(MAUVE())));
                }
                (rows, " Operator tree · /tree ".to_owned(), None)
            }
            TreeModal::Loaded(picker) => match &picker.step {
                TreePickerStep::ConfirmSummarize {
                    target_preview,
                    choice,
                    ..
                } => {
                    let mut rows: Vec<Line<'static>> = vec![
                        Line::styled(
                            "Summarize abandoned branch entries before switching?",
                            Style::default().fg(TEXT()).add_modifier(Modifier::BOLD),
                        ),
                        Line::styled(
                            clip_text(
                                &format!("Target: {}", display_text(target_preview)),
                                inner_width,
                            ),
                            Style::default().fg(SUBTEXT()),
                        ),
                    ];
                    if let Some(error) = &picker.error {
                        rows.extend(wrapped_lines(
                            vec![Line::styled(
                                display_text(error),
                                Style::default().fg(super::super::render::RED()),
                            )],
                            width.saturating_sub(2),
                        ));
                    }
                    rows.push(Line::default());
                    for item in BranchSummaryChoice::ALL {
                        let active = item == *choice;
                        let bg = if active { SURFACE2() } else { BASE() };
                        let prefix = if active { "▸ " } else { "  " };
                        let row_text = clip_text(&format!("{prefix}{}", item.label()), inner_width);
                        let pad = inner_width.saturating_sub(row_text.width());
                        rows.push(Line::raw(format!("{row_text}{}", " ".repeat(pad))).style(
                            Style::default().fg(TEXT()).bg(bg).add_modifier(if active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                        ));
                    }
                    rows.push(Line::default());
                    for line in footer_lines {
                        rows.push(Line::raw(line).style(Style::default().fg(MAUVE())));
                    }
                    (rows, " Summarize branch? · /tree ".to_owned(), None)
                }
                TreePickerStep::CustomInstructions {
                    target_preview,
                    input,
                    cursor,
                    ..
                } => {
                    let pos = cursor.position(input);
                    let before = display_text(&input[..pos]);
                    let after = display_text(&input[pos..]);
                    let prompt_prefix = "Instructions: ";
                    let prompt_room = inner_width.saturating_sub(prompt_prefix.width() + 1);
                    let prompt_text = format!("{before}▏{after}");
                    let mut rows: Vec<Line<'static>> = vec![
                        Line::styled(
                            clip_text(
                                &format!("Target: {}", display_text(target_preview)),
                                inner_width,
                            ),
                            Style::default().fg(SUBTEXT()),
                        ),
                        Line::from(vec![
                            Span::styled(
                                prompt_prefix,
                                Style::default().fg(MAUVE()).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                clip_text(&prompt_text, prompt_room.max(1)),
                                Style::default().fg(TEXT()),
                            ),
                        ]),
                    ];
                    if let Some(error) = &picker.error {
                        rows.extend(wrapped_lines(
                            vec![Line::styled(
                                display_text(error),
                                Style::default().fg(super::super::render::RED()),
                            )],
                            width.saturating_sub(2),
                        ));
                    }
                    rows.push(Line::default());
                    for line in footer_lines {
                        rows.push(Line::raw(line).style(Style::default().fg(MAUVE())));
                    }
                    let cursor_col = prompt_prefix.width() + before.width();
                    (
                        rows,
                        " Summarize branch · Custom prompt ".to_owned(),
                        Some((cursor_col, 2u16)),
                    )
                }
                TreePickerStep::Browse => {
                    let pos = picker.cursor.position(&picker.query);
                    let before = display_text(&picker.query[..pos]);
                    let after = display_text(&picker.query[pos..]);
                    let search_prefix = "Search: ";
                    let search_room = inner_width.saturating_sub(search_prefix.width() + 1);
                    let search_text = format!("{before}▏{after}");
                    let mut rows: Vec<Line<'static>> = vec![Line::from(vec![
                        Span::styled(
                            search_prefix,
                            Style::default().fg(MAUVE()).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            clip_text(&search_text, search_room.max(1)),
                            Style::default().fg(TEXT()),
                        ),
                    ])];

                    if let Some(error) = &picker.error {
                        rows.extend(wrapped_lines(
                            vec![Line::styled(
                                display_text(error),
                                Style::default().fg(super::super::render::RED()),
                            )],
                            width.saturating_sub(2),
                        ));
                    }

                    let visible = picker.visible_rows();
                    let selected = picker.selected.min(visible.len().saturating_sub(1));
                    let max_list_rows = usize::from(outer.height.saturating_sub(7)).clamp(1, 14);

                    if picker.tree.entries.is_empty() {
                        rows.push(
                            Line::raw("No turns in this Operator session yet.")
                                .style(Style::default().fg(SUBTEXT())),
                        );
                    } else if visible.is_empty() {
                        rows.push(
                            Line::raw("No tree entries match current filter or search.")
                                .style(Style::default().fg(PEACH())),
                        );
                    } else {
                        let start = selected.saturating_add(1).saturating_sub(max_list_rows);
                        for (idx, row) in visible.iter().enumerate().skip(start).take(max_list_rows)
                        {
                            let active_sel = idx == selected;
                            let bg = if active_sel { SURFACE2() } else { BASE() };
                            let marker = if row.active_branch { "● " } else { "  " };
                            let role_fg = match row.kind {
                                OperatorTreeEntryKind::User => MAUVE(),
                                OperatorTreeEntryKind::Assistant { .. } => BLUE(),
                                OperatorTreeEntryKind::Compaction
                                | OperatorTreeEntryKind::BranchSummary => PEACH(),
                                OperatorTreeEntryKind::CustomMessage
                                | OperatorTreeEntryKind::ToolResult
                                | OperatorTreeEntryKind::ModelChange
                                | OperatorTreeEntryKind::ThinkingLevelChange
                                | OperatorTreeEntryKind::Other => SUBTEXT(),
                            };
                            let leaf_badge = if row.current_leaf { " ← active" } else { "" };
                            let role_tag = format!("{}: ", row.role_label);
                            let prefix_width =
                                row.connector.width() + marker.width() + role_tag.width();
                            let preview_room = inner_width.saturating_sub(prefix_width);
                            let preview_raw = format!("{}{leaf_badge}", display_text(&row.preview));
                            let clipped_preview = clip_text(&preview_raw, preview_room);
                            let used = prefix_width + clipped_preview.width();
                            let pad = inner_width.saturating_sub(used);

                            rows.push(Line::from(vec![
                                Span::styled(
                                    row.connector.clone(),
                                    Style::default()
                                        .fg(if active_sel { TEXT() } else { SUBTEXT() })
                                        .bg(bg),
                                ),
                                Span::styled(
                                    marker,
                                    Style::default()
                                        .fg(if row.active_branch {
                                            GREEN()
                                        } else {
                                            SUBTEXT()
                                        })
                                        .bg(bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    role_tag,
                                    Style::default()
                                        .fg(role_fg)
                                        .bg(bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("{clipped_preview}{}", " ".repeat(pad)),
                                    Style::default().fg(TEXT()).bg(bg),
                                ),
                            ]));
                        }
                    }

                    for line in footer_lines {
                        rows.push(Line::raw(line).style(Style::default().fg(MAUVE())));
                    }
                    let leaf_status = if picker.tree.entries.is_empty() {
                        "empty"
                    } else if picker.tree.current_leaf_id.is_some() {
                        "active"
                    } else {
                        "root"
                    };
                    let title = format!(
                        " Operator tree · /tree · filter: {} · {} ",
                        picker.filter.as_str(),
                        leaf_status
                    );
                    let cursor_col = search_prefix.width() + before.width();
                    (rows, title, Some((cursor_col, 1u16)))
                }
            },
        };

        let height = (lines.len() as u16 + 2).min(outer.height);
        let area = Rect::new(
            outer.x + (outer.width - width) / 2,
            outer.y + (outer.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .style(Style::default().fg(TEXT()).bg(BASE()))
                    .border_style(Style::default().fg(MAUVE())),
            ),
            area,
        );
        if let Some((col, row_offset)) = modal_cursor
            && area.height > row_offset + 1
            && area.width >= 12
        {
            let bounded = col.min(usize::from(area.width.saturating_sub(3))) as u16;
            frame.set_cursor_position((area.x + 1 + bounded, area.y + row_offset));
        }
    }
}

pub(super) fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_cost_usd_nanos(nanos: u64) -> String {
    let whole = nanos / 1_000_000_000;
    let frac = nanos % 1_000_000_000;
    let frac9 = format!("{frac:09}");
    let trimmed = frac9.trim_end_matches('0');
    let decimals = if trimmed.len() < 4 {
        &frac9[..4]
    } else {
        trimmed
    };
    format!("${}.{decimals}", format_count(whole))
}

//! The dashboard's key bindings. One entry per key in an input mode carries the
//! label, the description, the reason the key is unavailable, and the action to
//! run. `key_action`, the footer, the key popup and the palette all read this
//! table, so a hint can never disagree with what the key does.

use super::state::{find_session, workspace_heading};
use super::{Dashboard, DashboardAction, InputMode, TreeRow};
use crate::task_tui::TasksView;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ovrcr_protocol::{SessionKind, SessionPhase};

/// What a key does. Dispatch, the key popup and the palette run these directly,
/// without synthesising a key event to reach one another. `Capture` is the one
/// exception, and says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Palette,
    Agents,
    Operator,
    OperatorQuick,
    OperatorKey(KeyCode, KeyModifiers),
    NewAgentSession,
    NewTerminal,
    CreateTerminal,
    CreateWorkspace,
    RegisterProject,
    CloseTerminal,
    RemoveWorkspace,
    RemoveProject,
    Tasks,
    Detach,
    Focus,
    Pause,
    TakeControl,
    ReturnControl,
    Resume,
    /// Enter on a session that is no longer live: resume the conversation or
    /// reopen a fresh shell in the same row, through the palette's confirmation.
    Reopen,
    MarkReviewed,
    CopyScreen,
    History,
    Split,
    SplitDown,
    FocusPane(super::PaneDirection),
    SwapPane(super::PaneDirection),
    ResizePane(super::PaneResize),
    ZoomPane,
    ClosePane,
    OtherPane,
    PreviousPane,
    NextSession,
    PreviousSession,
    /// Select the next session that needs the user; see `attention`.
    NextAttention,
    ToggleNotifications,
    #[cfg(target_os = "macos")]
    NotificationSettings,
    ToggleSound,
    CycleLocalTerminals,
    ToggleSidebar,
    ToggleSidebarView,
    QuotaDetails,
    /// The Settings editor. Reached from the menu and the palette
    /// only; it has no Browse key of its own.
    Settings,
    /// The Events popup. Reached from the menu and the palette only;
    /// it has no Browse key of its own.
    Events,
    Leader,
    Help,
    /// Open a key-popup group rather than run an action.
    Group(char),
    /// Labels visible Agent rows until a digit selects, or Esc/Ctrl-g closes.
    SidebarJump,
    /// A Copy or History motion key. Those modes keep their own dispatcher, which
    /// reads a key event rather than an action, so this is the one action that
    /// rebuilds the event it names instead of calling a handler. Folding that
    /// dispatcher into the table is the follow-up.
    Capture(KeyCode),
    /// Leave Copy or History for Browse.
    Browse,
}

/// Where the key popup's group shows a binding, and under which key there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GroupSlot {
    pub group: char,
    pub key: &'static str,
}

/// The one reason a key-popup group keeps a row, dimmed, instead of dropping it:
/// the pane has not acknowledged a screen yet, so the key becomes available on
/// its own. Every other reason means the action does not apply to this target.
const WAITING: &str = "waiting for acknowledged screen";
const SIDEBAR_JUMP_BLOCKED: &str = "close the current overlay before pressing Ctrl-g";
pub(super) const LAUNCH_BLOCKED: &str = "root workspace is not on the default branch";
pub(super) const ROOT_PROTECTED: &str = "repository-root workspace cannot be removed";
pub(super) struct KeyBinding {
    /// The label the footer and the popup print.
    pub key: &'static str,
    /// The key this binding answers to, after arrow and back-tab folding.
    pub code: KeyCode,
    pub name: &'static str,
    pub description: String,
    /// Why the binding is unavailable, or `None` while it is enabled.
    pub reason: Option<&'static str>,
    pub action: Action,
    /// Ignore repeat and release, so a toggle fires once per press.
    pub press_only: bool,
    /// Answer only to the unmodified key. `whichkey_key` claims the popup keys
    /// before dispatch sees them and refuses any Ctrl, Alt or Super, so Browse's
    /// modifier fold must not hand them a modified key either.
    pub bare: bool,
    pub group: Option<GroupSlot>,
}

pub(super) struct KeyGroup {
    pub title: String,
    pub keys: Vec<KeyBinding>,
}

pub(super) fn key_binding(
    key: &'static str,
    name: &'static str,
    description: String,
    code: KeyCode,
    action: Action,
) -> KeyBinding {
    KeyBinding {
        key,
        code,
        name,
        description,
        reason: None,
        action,
        press_only: false,
        bare: false,
        group: None,
    }
}

/// A Copy or History key: the capture dispatcher interprets it.
fn capture(
    key: &'static str,
    name: &'static str,
    description: String,
    code: KeyCode,
) -> KeyBinding {
    key_binding(key, name, description, code, Action::Capture(code))
}

/// Browse's own modifier rule, kept from the dispatcher this table replaced:
/// Alt and Shift never select a different action, so `Alt-x` closes the pane
/// that `x` closes. Command stays present so it cannot become a bare Browse
/// action; Ctrl reaches Browse only as Ctrl-t. The key popup is stricter and
/// matches bindings without this fold.
fn browse_modifiers(mut key: KeyEvent) -> KeyEvent {
    key.modifiers &=
        KeyModifiers::CONTROL | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META;
    key
}

/// Arrows and back-tab are spellings of the letter keys a `j/Down` style label
/// names. A single-character label answers to that character alone, so an arrow
/// never stands in for it.
fn folded(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Left => KeyCode::Char('h'),
        KeyCode::Down => KeyCode::Char('j'),
        KeyCode::Up => KeyCode::Char('k'),
        KeyCode::Right => KeyCode::Char('l'),
        KeyCode::BackTab => KeyCode::Tab,
        code => code,
    }
}

impl KeyBinding {
    pub(super) fn unless(mut self, reason: Option<&'static str>) -> Self {
        if let Some(reason) = reason {
            self.reason = Some(reason);
            self.description = format!("{}: {reason}", self.name);
        }
        self
    }

    fn once(mut self) -> Self {
        self.press_only = true;
        self
    }

    fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Show in key-popup group `group` under `key`.
    fn group(mut self, group: char, key: &'static str) -> Self {
        self.group = Some(GroupSlot { group, key });
        self
    }

    pub(super) fn enabled(&self) -> bool {
        self.reason.is_none()
    }

    /// A group drops a row the current target cannot use, and dims one that is
    /// only waiting for the screen.
    pub(super) fn shown_in_group(&self) -> bool {
        self.group.is_some_and(|slot| slot.group == 's')
            || self.enabled()
            || matches!(
                self.reason,
                Some(WAITING | LAUNCH_BLOCKED | ROOT_PROTECTED | SIDEBAR_JUMP_BLOCKED)
            )
    }

    /// This binding as the popup group lists it: the group's label, and the
    /// single key that label names.
    pub(super) fn with_group_key(mut self, key: &'static str) -> Self {
        self.key = key;
        let mut chars = key.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            self.code = KeyCode::Char(ch);
        }
        self
    }

    pub(super) fn matches(&self, key: KeyEvent) -> bool {
        if self.press_only && key.kind != KeyEventKind::Press {
            return false;
        }
        if self.action == Action::PreviousPane {
            return key.code == KeyCode::BackTab;
        }
        if self.action == Action::OtherPane && key.code == KeyCode::BackTab {
            return false;
        }
        if let Action::OperatorKey(code, modifiers) = self.action {
            if self.key == "↑/↓" && code == KeyCode::Down && modifiers.is_empty() {
                return matches!(key.code, KeyCode::Up | KeyCode::Down) && key.modifiers.is_empty();
            }
            return key.code == code && key.modifiers == modifiers;
        }
        if self.action == Action::SidebarJump {
            // Some hosts deliver Ctrl-g as BEL (`\u{7}`) rather than a
            // Control-modified `g`; `is_browse_key` accepts both spellings.
            return (key.code == KeyCode::Char('g') && key.modifiers == KeyModifiers::CONTROL)
                || (key.code == KeyCode::Char('\u{7}') && key.modifiers.is_empty());
        }
        if key.modifiers.intersects(
            KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META,
        ) {
            return false;
        }
        match self.action {
            Action::OperatorQuick => return is_operator_quick_key(key),
            // Tasks answers to the bare key and to Ctrl-t.
            Action::Tasks => {
                return key.code == KeyCode::Char('t')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::CONTROL);
            }
            Action::Browse => {
                return key.modifiers.contains(KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('g');
            }
            _ => {}
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.action == Action::ResizePane(super::PaneResize::Taller) {
            return matches!(key.code, KeyCode::Char('+' | '='));
        }
        if self.key.chars().count() == 1 {
            return key.code == self.code;
        }
        folded(key.code) == self.code
    }
}

impl Dashboard {
    /// The one binding the current input mode gives `key`.
    pub(super) fn key_binding_for(&self, key: KeyEvent) -> Option<KeyBinding> {
        let browse = self.mode == InputMode::Browse;
        // ponytail: rebuilds the table per key; it is already rebuilt per draw.
        keymap(self)
            .into_iter()
            .flat_map(|group| group.keys)
            // Pane-direction and placeholder rows only run inside the popup;
            // direct Browse lookup must keep j/k and arrows on the sidebar.
            .filter(|binding| {
                !browse || !matches!(binding.action, Action::FocusPane(_) | Action::SwapPane(_))
            })
            .find(|binding| {
                binding.matches(
                    if browse && !binding.bare && !matches!(binding.action, Action::OperatorKey(..))
                    {
                        browse_modifiers(key)
                    } else {
                        key
                    },
                )
            })
    }

    /// Run a binding's action. The key popup and the palette reach the same
    /// handlers as a bare key press.
    pub(super) fn run(&mut self, action: Action) -> DashboardAction {
        if action == Action::OperatorQuick {
            return self.open_operator_quick_message();
        }
        self.agent_typing = None;
        // Opening a group stays inside the popup: it neither closes the popup
        // nor clears the notice, so it answers before the shared preamble.
        if let Action::Group(group) = action {
            return self.open_group(group);
        }
        self.whichkey = None;
        // Every action but these reached its handler through `key_action`, whose
        // press preamble clears the notice; a popup or palette row clicked with
        // the mouse never passes that preamble, so clear it here.
        if !matches!(action, Action::RemoveWorkspace | Action::RemoveProject) {
            self.desktop.notice = None;
        }
        let action = match action {
            Action::Palette => self.open_palette(),
            Action::Agents => self.open_agent_search(),
            Action::Operator => self.open_operator(),
            Action::OperatorQuick => unreachable!(),
            Action::SidebarJump => self.begin_sidebar_jump(),
            Action::OperatorKey(code, modifiers) => {
                self.operator_key(KeyEvent::new(code, modifiers))
            }
            Action::NewAgentSession => self.open_new_agent_session(),
            Action::NewTerminal => self.open_new_terminal(),
            Action::CreateTerminal => self.open_create_terminal(),
            Action::CreateWorkspace => self.open_create_workspace(),
            Action::RegisterProject => self.open_register_project(),
            Action::CloseTerminal => {
                if let Some(action) = self.soft_fail_if_provisional() {
                    return action;
                }
                self.open_close_terminal()
            }
            Action::RemoveWorkspace => {
                if let Some(action) = self.soft_fail_if_provisional() {
                    return action;
                }
                self.open_remove_context(true)
            }
            Action::RemoveProject => self.open_remove_context(false),
            Action::Tasks => {
                if let Some(begin) = self.history_begin_request.as_mut() {
                    begin.cancelled = true;
                }
                self.cancel_mouse_gesture();
                let (project, _) = self.creation_context();
                self.tasks = Some(TasksView::with_projects(&self.hierarchy, &project));
                DashboardAction::Redraw
            }
            Action::Detach => DashboardAction::Detach,
            Action::Focus => {
                if let Some(container) = self.selected_container.clone()
                    && self.toggle_row_collapse(&container)
                {
                    self.clamp_tree_offset(self.tree_viewport_height());
                    return DashboardAction::Redraw;
                }
                if self.input_is_allowed() {
                    self.mode = InputMode::Terminal;
                    DashboardAction::Redraw
                } else {
                    self.refuse_input()
                }
            }
            Action::TakeControl => self.assignment_control_request(true),
            Action::ReturnControl => self.assignment_control_request(false),
            Action::Pause => self.pause_request(true),
            Action::Resume => self.pause_request(false),
            Action::Reopen => self.open_reopen_terminal(),
            Action::MarkReviewed => self.mark_reviewed_request(),
            Action::CopyScreen => self.begin_copy(),
            Action::History => self.begin_history_request(false),
            Action::Split => self.open_split_chooser(super::SplitDirection::Right),
            Action::SplitDown => self.open_split_chooser(super::SplitDirection::Down),
            Action::FocusPane(direction) => {
                if let Some(index) = self.pane_neighbor(direction) {
                    self.focus_pane(index);
                }
                DashboardAction::Redraw
            }
            Action::SwapPane(direction) => {
                self.swap_focused_pane(direction);
                DashboardAction::Redraw
            }
            Action::ResizePane(resize) => {
                self.resize_focused_pane(resize);
                DashboardAction::Redraw
            }
            Action::ZoomPane => self.toggle_pane_zoom(),
            Action::ClosePane => {
                if self.action_session().is_some() {
                    self.close_focused_pane();
                }
                DashboardAction::Redraw
            }
            // Dispatch runs a disabled binding's action so it can refuse in its
            // own words, so every action holds its own bound: this one keeps the
            // pane count the "only one pane" reason reports.
            Action::OtherPane => {
                if self.action_session().is_some() && self.panes.len() > 1 {
                    self.focus_pane((self.focused_pane + 1) % self.panes.len());
                }
                DashboardAction::Redraw
            }
            Action::PreviousPane => {
                if self.action_session().is_some() && self.panes.len() > 1 {
                    self.focus_pane((self.focused_pane + self.panes.len() - 1) % self.panes.len());
                }
                DashboardAction::Redraw
            }
            Action::NextSession => {
                self.move_selection(1);
                if self.action_session().is_some() {
                    self.request_selected()
                } else {
                    DashboardAction::Redraw
                }
            }
            Action::PreviousSession => {
                self.move_selection(-1);
                if self.action_session().is_some() {
                    self.request_selected()
                } else {
                    DashboardAction::Redraw
                }
            }
            Action::NextAttention => self.jump_to_attention(),
            Action::ToggleNotifications => self.toggle_desktop_notifications(),
            #[cfg(target_os = "macos")]
            Action::NotificationSettings => self.recover_notification_permission(),
            Action::ToggleSound => self.toggle_ready_sound(),
            Action::CycleLocalTerminals => self.cycle_automatic_local_terminals(),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::ToggleSidebarView => self.toggle_sidebar_view(),
            Action::QuotaDetails => self.open_quota_details(),
            Action::Settings => self.open_details(super::quota::Details::Settings),
            Action::Events => self.open_events(),
            Action::Leader => self.open_whichkey(true),
            Action::Help => self.open_whichkey(false),
            Action::Capture(code) => self.capture_key(KeyEvent::new(code, KeyModifiers::NONE)),
            Action::Browse => {
                self.capture_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            }
            Action::Group(group) => self.open_group(group),
        };
        self.reveal_queued_notice();
        action
    }

    /// Hand a Copy or History key to the dispatcher that owns that capture.
    fn capture_key(&mut self, key: KeyEvent) -> DashboardAction {
        match self.mode {
            InputMode::History => self.history_key_action(key),
            InputMode::Copy => self.copy_key_action(key),
            _ => DashboardAction::None,
        }
    }
}

pub(super) fn agents_binding() -> KeyBinding {
    key_binding(
        "s",
        "Agents",
        "Other running agents: Waiting Input first, then Unread; excludes current Agent. Candidates/order captured on open; reopen to refresh. Enter switches; typing waits for acknowledged screens. Loading input is discarded; Ctrl-g/Esc cancels."
            .into(),
        KeyCode::Char('s'),
        Action::Agents,
    )
    .group('v', "s")
}

pub(super) fn sidebar_jump_binding(dashboard: &Dashboard) -> Option<KeyBinding> {
    if dashboard.sidebar_preference() == Some(0)
        || !matches!(dashboard.mode, InputMode::Browse | InputMode::Terminal)
        || dashboard.operator.visible
    {
        return None;
    }
    let blocked = dashboard.sidebar_jump_modal_priority_open()
        || dashboard.agent_typing.is_some()
        || dashboard
            .history_begin_request
            .as_ref()
            .is_some_and(|begin| !begin.cancelled)
        || dashboard.deferred_history_at_tail.is_some()
        || !dashboard.mouse_focused;
    Some(
        key_binding(
            "Ctrl-g",
            "Jump to visible Agent",
            "Label the first nine visible Agent rows; press 1–9 to jump, Esc or Ctrl-g to close"
                .into(),
            KeyCode::Char('g'),
            Action::SidebarJump,
        )
        .once()
        .group('v', "Ctrl-g")
        .unless(blocked.then_some(SIDEBAR_JUMP_BLOCKED)),
    )
}

/// The Quick message key. `Dashboard::dispatch_key` reserves it everywhere except
/// Terminal mode with nothing over the pane, where it goes to the program.
pub(super) fn is_operator_quick_key(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('o') && key.modifiers == KeyModifiers::CONTROL
}
pub(super) fn keymap(dashboard: &Dashboard) -> Vec<KeyGroup> {
    let mut groups = mode_keymap(dashboard);
    let mut keys = vec![
        key_binding(
            "Ctrl-o",
            "Quick message",
            "Send a message to the Operator from any pane; it targets the one conversation the full view shows. In Terminal mode Ctrl-o goes to the program; press Ctrl-g first".into(),
            KeyCode::Char('o'),
            Action::OperatorQuick,
        )
        .once(),
    ];
    if let Some(binding) = sidebar_jump_binding(dashboard) {
        keys.push(binding);
    }
    groups.push(KeyGroup {
        title: "Global".into(),
        keys,
    });
    groups
}
fn mode_keymap(dashboard: &Dashboard) -> Vec<KeyGroup> {
    use KeyCode::{Char, Enter, Esc, PageDown, PageUp, Tab};
    if dashboard.operator_is_editing() {
        let native = |label, name, code, modifiers| {
            key_binding(
                label,
                name,
                format!("Operator: {name}"),
                code,
                Action::OperatorKey(code, modifiers),
            )
        };
        if let Some(overlay) = dashboard.operator_overlay_keymap() {
            use super::operator::OperatorOverlayKeymap;
            return match overlay {
                OperatorOverlayKeymap::SkillPicker => vec![KeyGroup {
                    title: "Operator skills".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Prepare", Enter, KeyModifiers::NONE),
                        native("Ctrl-c", "Clear", Char('c'), KeyModifiers::CONTROL),
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::ProviderPicker => vec![KeyGroup {
                    title: "Operator provider".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Switch", Enter, KeyModifiers::NONE),
                        native("→/Tab", "Models", KeyCode::Right, KeyModifiers::NONE),
                        native("Ctrl-c", "Clear", Char('c'), KeyModifiers::CONTROL),
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::ModelPicker => vec![KeyGroup {
                    title: "Operator model".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Pick", Enter, KeyModifiers::NONE),
                        native("Ctrl-c", "Clear", Char('c'), KeyModifiers::CONTROL),
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::ReasoningPicker => vec![KeyGroup {
                    title: "Operator reasoning".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Pick", Enter, KeyModifiers::NONE),
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::SessionModal => vec![KeyGroup {
                    title: "Operator session".into(),
                    keys: vec![
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                        native("Enter", "Close", Enter, KeyModifiers::NONE),
                        native("q", "Close", Char('q'), KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::TreeLoading => vec![KeyGroup {
                    title: "Operator tree".into(),
                    keys: vec![native("Esc", "Close", Esc, KeyModifiers::NONE)],
                }],
                OperatorOverlayKeymap::TreeBrowse => vec![KeyGroup {
                    title: "Operator tree".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Switch", Enter, KeyModifiers::NONE),
                        native("Tab", "Filter mode", Tab, KeyModifiers::NONE),
                        native("Ctrl-f", "Filter mode", Char('f'), KeyModifiers::CONTROL),
                        native("Ctrl-u", "User-only", Char('u'), KeyModifiers::CONTROL),
                        native("Ctrl-c", "Clear", Char('c'), KeyModifiers::CONTROL),
                        native("Esc", "Close", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::TreeConfirmSummarize => vec![KeyGroup {
                    title: "Summarize branch".into(),
                    keys: vec![
                        native("↑/↓", "Select", KeyCode::Down, KeyModifiers::NONE),
                        native("Enter", "Confirm", Enter, KeyModifiers::NONE),
                        native("Esc", "Back", Esc, KeyModifiers::NONE),
                    ],
                }],
                OperatorOverlayKeymap::TreeCustomInstructions => vec![KeyGroup {
                    title: "Summarize branch".into(),
                    keys: vec![
                        native("Enter", "Summarize", Enter, KeyModifiers::NONE),
                        native("Ctrl-c", "Clear", Char('c'), KeyModifiers::CONTROL),
                        native("Esc", "Back", Esc, KeyModifiers::NONE),
                    ],
                }],
            };
        }
        if dashboard.operator_slash_menu_open() {
            return vec![KeyGroup {
                title: "Operator commands".into(),
                keys: vec![
                    native("↑/↓", "Select command", KeyCode::Down, KeyModifiers::NONE),
                    native("Tab", "Complete", Tab, KeyModifiers::NONE),
                    native("Enter", "Run", Enter, KeyModifiers::NONE),
                    native("Esc", "Dismiss", Esc, KeyModifiers::NONE),
                    native("Ctrl-g", "Browse", Char('g'), KeyModifiers::CONTROL),
                ],
            }];
        }
        if dashboard.operator_transcript_focused() {
            return vec![KeyGroup {
                title: "Operator transcript".into(),
                keys: vec![
                    native("Enter", "Open or close", Enter, KeyModifiers::NONE),
                    native("↑/↓", "Select entry", KeyCode::Down, KeyModifiers::NONE),
                    native("PageUp", "Earlier", PageUp, KeyModifiers::NONE),
                    native("PageDown", "Later", PageDown, KeyModifiers::NONE),
                    native("Tab", "Composer", Tab, KeyModifiers::NONE),
                    native("Ctrl-p", "Model", Char('p'), KeyModifiers::CONTROL),
                    native(
                        "Ctrl-t",
                        "Reasoning level",
                        Char('t'),
                        KeyModifiers::CONTROL,
                    ),
                    native("Ctrl-g", "Browse", Char('g'), KeyModifiers::CONTROL),
                ],
            }];
        }
        let mut keys = vec![
            native("Enter", "Send", Enter, KeyModifiers::NONE).unless(
                (!dashboard.operator_submit_available()).then_some("conversation cannot submit"),
            ),
            native("Shift-Enter", "Newline", Enter, KeyModifiers::SHIFT),
            native("Ctrl-l", "Toggle sidebar", Char('l'), KeyModifiers::CONTROL),
            native("Ctrl-p", "Model", Char('p'), KeyModifiers::CONTROL),
            native(
                "Ctrl-t",
                "Reasoning level",
                Char('t'),
                KeyModifiers::CONTROL,
            ),
            native("Tab", "Transcript", Tab, KeyModifiers::NONE),
            native("PageUp", "Earlier", PageUp, KeyModifiers::NONE),
            native("PageDown", "Later", PageDown, KeyModifiers::NONE),
            native("Ctrl-g", "Browse", Char('g'), KeyModifiers::CONTROL),
        ];
        keys.push(
            native(
                "Ctrl-c",
                "Clear draft / Stop if empty",
                Char('c'),
                KeyModifiers::CONTROL,
            )
            .once(),
        );
        for (label, name, ch, modifiers) in [
            ("Ctrl-a", "Line start", 'a', KeyModifiers::CONTROL),
            ("Ctrl-e", "Line end", 'e', KeyModifiers::CONTROL),
            ("Ctrl-b", "Previous grapheme", 'b', KeyModifiers::CONTROL),
            ("Ctrl-f", "Next grapheme", 'f', KeyModifiers::CONTROL),
            (
                "Ctrl-h",
                "Delete previous grapheme",
                'h',
                KeyModifiers::CONTROL,
            ),
            ("Ctrl-d", "Delete next grapheme", 'd', KeyModifiers::CONTROL),
            ("Ctrl-u", "Delete line prefix", 'u', KeyModifiers::CONTROL),
            ("Ctrl-k", "Delete line suffix", 'k', KeyModifiers::CONTROL),
            ("Ctrl-w", "Delete previous word", 'w', KeyModifiers::CONTROL),
            ("Alt-b", "Previous word", 'b', KeyModifiers::ALT),
            ("Alt-f", "Next word", 'f', KeyModifiers::ALT),
        ] {
            keys.push(native(label, name, Char(ch), modifiers));
        }
        if dashboard.operator_stop_available() {
            keys.push(native(
                "Ctrl-x",
                "Stop selected turn",
                Char('x'),
                KeyModifiers::CONTROL,
            ));
        }
        return vec![KeyGroup {
            title: "Operator".into(),
            keys,
        }];
    }
    if dashboard.mode == InputMode::Terminal {
        return Vec::new();
    }
    let help = || {
        vec![
            key_binding(
                "Space",
                "Menu",
                "Show keys; the next key runs an action".into(),
                Char(' '),
                Action::Leader,
            )
            .bare(),
            key_binding(
                "?",
                "Help",
                "Browse available keys; Enter or click runs an action".into(),
                Char('?'),
                Action::Help,
            )
            .bare(),
        ]
    };
    if matches!(dashboard.mode, InputMode::Copy | InputMode::History) {
        let history = dashboard.mode == InputMode::History;
        let capture_name = if history {
            "frozen history"
        } else {
            "captured screen"
        };
        let captured_session = if history {
            dashboard.history.as_ref().map(|view| view.opened.session)
        } else {
            dashboard.copy.as_ref().map(|copy| copy.session)
        };
        let target = captured_session
            .and_then(|id| find_session(dashboard, id))
            .map_or_else(
                || capture_name.to_owned(),
                |session| {
                    format!(
                        "{capture_name} of {} (#{}) in {} / {}",
                        session.display_name(),
                        session.id.0,
                        session.project,
                        session.workspace
                    )
                },
            );
        let copying = dashboard
            .history
            .as_ref()
            .is_some_and(|v| v.copy_job.is_some() || v.copy_completion.is_some());
        let reason = copying.then_some("copy in progress");
        let mut motion = vec![
            capture(
                "h/Left",
                "Move left",
                format!("Move left in the {target}"),
                Char('h'),
            )
            .unless(reason),
            capture(
                "j/Down",
                "Move down",
                format!("Move down in the {target}"),
                Char('j'),
            )
            .unless(reason),
            capture(
                "k/Up",
                "Move up",
                format!("Move up in the {target}"),
                Char('k'),
            )
            .unless(reason),
            capture(
                "l/Right",
                "Move right",
                format!("Move right in the {target}"),
                Char('l'),
            )
            .unless(reason),
        ];
        let bounds_reason = reason.or_else(|| {
            (history
                && dashboard
                    .history
                    .as_ref()
                    .is_none_or(|v| v.anchor.is_none()))
            .then_some("set an anchor with v first")
        });
        for (key, name, code) in [
            ("0", "Row start", '0'),
            ("$", "Row end", '$'),
            ("g", "First row", 'g'),
            ("G", "Last row", 'G'),
        ] {
            motion.push(
                capture(
                    key,
                    name,
                    format!("Move to {} in the {target}", name.to_lowercase()),
                    Char(code),
                )
                .unless(bounds_reason),
            );
        }
        if history {
            motion.extend([
                capture(
                    "PageUp",
                    "Previous page",
                    "Scroll one frozen history viewport up".into(),
                    PageUp,
                )
                .unless(reason),
                capture(
                    "PageDown",
                    "Next page",
                    "Scroll one frozen history viewport down".into(),
                    PageDown,
                )
                .unless(reason),
            ]);
        }
        motion.extend([
            capture(
                "Home",
                "Home",
                format!(
                    "Move to the {} start",
                    if history {
                        "history viewport or selected row"
                    } else {
                        "row"
                    }
                ),
                KeyCode::Home,
            )
            .unless(reason),
            capture(
                "End",
                "End",
                format!(
                    "Move to the {} end",
                    if history {
                        "history viewport or selected row"
                    } else {
                        "row"
                    }
                ),
                KeyCode::End,
            )
            .unless(reason),
        ]);
        let mut selection = vec![
            capture(
                "v",
                "Select",
                format!("Set the selection anchor in the {target}"),
                Char('v'),
            )
            .unless(reason),
            capture(
                "y",
                "Copy",
                format!("Send the selected {target} text to the clipboard; paste to verify"),
                Char('y'),
            )
            .unless(reason),
        ];
        if !history {
            selection.push(capture(
                "Enter",
                "Copy",
                "Send the selected captured text to the clipboard; paste to verify".into(),
                Enter,
            ));
        }
        return vec![
            KeyGroup {
                title: "Move".into(),
                keys: motion,
            },
            KeyGroup {
                title: "Selection".into(),
                keys: selection,
            },
            KeyGroup {
                title: "View".into(),
                keys: help(),
            },
            KeyGroup {
                title: "Exit".into(),
                keys: vec![
                    capture(
                        "Esc",
                        if copying { "Cancel copy" } else { "Back" },
                        if copying {
                            "Cancel the copy job; keep the history selection".into()
                        } else {
                            format!("Leave {target} and return to browse; sessions keep running")
                        },
                        Esc,
                    ),
                    capture(
                        "q",
                        "Exit",
                        format!("Leave {target} and return to browse; sessions keep running"),
                        Char('q'),
                    ),
                    key_binding(
                        "Ctrl-g",
                        "Browse",
                        format!("Leave {target} and return to browse; sessions keep running"),
                        Char('g'),
                        Action::Browse,
                    ),
                ],
            },
        ];
    }
    let selected = dashboard
        .action_session()
        .and_then(|id| find_session(dashboard, id));
    let (project, _) = dashboard.creation_context();
    let current = dashboard.current_workspace();
    let target = selected
        .map(|s| {
            let place = current
                .map(|workspace| workspace_heading(dashboard, workspace))
                .unwrap_or_else(|| s.project.clone());
            format!("{} (#{}) in {place}", s.display_name(), s.id.0)
        })
        .unwrap_or_default();
    let missing = selected.is_none().then_some("no session selected");
    let project_target = if project.is_empty() {
        "the project you choose"
    } else {
        &project
    };
    let running = selected.is_some_and(|s| s.phase == SessionPhase::Running);
    let paused = selected.is_some_and(|s| s.phase == SessionPhase::Paused);
    let mut view = vec![
        agents_binding(),
        key_binding(
            "o",
            "Operator",
            "Open the one Operator conversation".into(),
            Char('o'),
            Action::Operator,
        )
        .bare()
        .group('v', "o"),
        key_binding(
            "u",
            "Quota details",
            "Inspect native provider allowance, source, reset and freshness".into(),
            Char('u'),
            Action::QuotaDetails,
        )
        .bare()
        .group('v', "u"),
        key_binding(
            "t/Ctrl-t",
            "Tasks",
            "Open scheduled tasks; sessions keep running".into(),
            Char('t'),
            Action::Tasks,
        )
        .group('v', "t/Ctrl-t"),
        key_binding(
            ":",
            "Commands",
            "Search commands, sessions and settings".into(),
            Char(':'),
            Action::Palette,
        )
        .group('v', ":"),
        key_binding(
            "v",
            "Split right",
            format!("Split {target} to the right and choose a session; Esc keeps the suggestion"),
            Char('v'),
            Action::Split,
        )
        .unless(missing.or(dashboard.split_refusal(super::SplitDirection::Right)))
        .group('s', "v"),
        key_binding(
            "V",
            "Split down",
            format!("Split {target} down and choose a session; Esc keeps the suggestion"),
            Char('V'),
            Action::SplitDown,
        )
        .unless(missing.or(dashboard.split_refusal(super::SplitDirection::Down)))
        .group('s', "s"),
        key_binding(
            "Tab",
            "Next pane",
            "Focus the next pane; sessions keep running".into(),
            Tab,
            Action::OtherPane,
        )
        .unless(
            (dashboard.panes.len() < 2)
                .then_some("only one pane")
                .or(missing),
        )
        .group('s', "Tab"),
        key_binding(
            "Shift-Tab",
            "Previous pane",
            "Focus the previous pane; sessions keep running".into(),
            KeyCode::BackTab,
            Action::PreviousPane,
        )
        .unless(
            (dashboard.panes.len() < 2)
                .then_some("only one pane")
                .or(missing),
        )
        .group('s', "Shift-Tab"),
        key_binding(
            "z",
            if dashboard.zoomed { "Unzoom" } else { "Zoom" },
            if dashboard.zoomed {
                "Restore the pane layout; every session keeps running".into()
            } else {
                "Show the focused pane alone; other panes keep their place".into()
            },
            Char('z'),
            Action::ZoomPane,
        )
        .once()
        .unless(
            (dashboard.panes.len() < 2)
                .then_some("only one pane")
                .or(missing),
        )
        .group('s', "z"),
        key_binding(
            "x",
            "Close pane",
            format!("Hide the focused pane for {target}; its session keeps running"),
            Char('x'),
            Action::ClosePane,
        )
        .unless(
            (dashboard.panes.len() < 2)
                .then_some("only one pane")
                .or(missing),
        )
        .group('s', "x"),
        key_binding(
            "h",
            "Focus left",
            "Focus the pane to the left".into(),
            Char('h'),
            Action::FocusPane(super::PaneDirection::Left),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Left))
        .group('s', "h"),
        key_binding(
            "j",
            "Focus down",
            "Focus the pane below".into(),
            Char('j'),
            Action::FocusPane(super::PaneDirection::Down),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Down))
        .group('s', "j"),
        key_binding(
            "k",
            "Focus up",
            "Focus the pane above".into(),
            Char('k'),
            Action::FocusPane(super::PaneDirection::Up),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Up))
        .group('s', "k"),
        key_binding(
            "l",
            "Focus right",
            "Focus the pane to the right".into(),
            Char('l'),
            Action::FocusPane(super::PaneDirection::Right),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Right))
        .group('s', "l"),
        key_binding(
            "H",
            "Swap left",
            "Swap with the pane to the left; focus follows the session".into(),
            Char('H'),
            Action::SwapPane(super::PaneDirection::Left),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Left))
        .group('s', "H"),
        key_binding(
            "J",
            "Swap down",
            "Swap with the pane below; focus follows the session".into(),
            Char('J'),
            Action::SwapPane(super::PaneDirection::Down),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Down))
        .group('s', "J"),
        key_binding(
            "K",
            "Swap up",
            "Swap with the pane above; focus follows the session".into(),
            Char('K'),
            Action::SwapPane(super::PaneDirection::Up),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Up))
        .group('s', "K"),
        key_binding(
            "L",
            "Swap right",
            "Swap with the pane to the right; focus follows the session".into(),
            Char('L'),
            Action::SwapPane(super::PaneDirection::Right),
        )
        .unless(dashboard.pane_direction_refusal(super::PaneDirection::Right))
        .group('s', "L"),
        key_binding(
            "<",
            "Narrower",
            "Shrink the focused pane by 2 columns".into(),
            Char('<'),
            Action::ResizePane(super::PaneResize::Narrower),
        )
        .unless(dashboard.pane_resize_refusal(super::SplitDirection::Right))
        .group('s', "<"),
        key_binding(
            ">",
            "Wider",
            "Grow the focused pane by 2 columns".into(),
            Char('>'),
            Action::ResizePane(super::PaneResize::Wider),
        )
        .unless(dashboard.pane_resize_refusal(super::SplitDirection::Right))
        .group('s', ">"),
        key_binding(
            "-",
            "Shorter",
            "Shrink the focused pane by 1 row".into(),
            Char('-'),
            Action::ResizePane(super::PaneResize::Shorter),
        )
        .unless(dashboard.pane_resize_refusal(super::SplitDirection::Down))
        .group('s', "-"),
        key_binding(
            "+/=",
            "Taller",
            "Grow the focused pane by 1 row (+ or =)".into(),
            Char('+'),
            Action::ResizePane(super::PaneResize::Taller),
        )
        .unless(dashboard.pane_resize_refusal(super::SplitDirection::Down))
        .group('s', "+/="),
        key_binding(
            "j/Down",
            "Next row",
            "Select the next visible sidebar row".into(),
            Char('j'),
            Action::NextSession,
        )
        .group('v', "j/Down"),
        key_binding(
            "k/Up",
            "Previous row",
            "Select the previous visible sidebar row".into(),
            Char('k'),
            Action::PreviousSession,
        )
        .group('v', "k/Up"),
        key_binding(
            "b",
            if dashboard.sidebar_hidden {
                "Show sidebar"
            } else {
                "Hide sidebar"
            },
            "Hide or show the sidebar; the panes take its width; j and k still move the selection"
                .into(),
            Char('b'),
            Action::ToggleSidebar,
        )
        .once()
        .group('v', "b"),
        key_binding(
            "m",
            if dashboard.settings.sidebar_view == ovrcr_protocol::SidebarView::Tree {
                "Recent activity"
            } else {
                "Tree sidebar"
            },
            "Switch between the project tree and Agents ordered by recent activity; save the choice through the Server"
                .into(),
            Char('m'),
            Action::ToggleSidebarView,
        )
        .once()
        .group('v', "m"),
        {
            let next = dashboard.next_attention();
            key_binding(
                "i",
                match next {
                    Some((super::attention::Attention::Input, _)) => "Next input needed",
                    _ => "Next ready",
                },
                "Select the next session that needs you: input requests first, then unread responses, in sidebar order; wraps"
                    .into(),
                Char('i'),
                Action::NextAttention,
            )
            .unless(next.is_none().then_some("no session needs you"))
            .once()
            .group('v', "i")
        },
    ];
    view.extend(help());
    let (enter_name, enter_description, enter_disabled, enter_action) = if let Some(container) =
        dashboard.selected_container.as_ref()
    {
        let collapsed = match container {
            TreeRow::Project { name } => dashboard.collapsed_projects.contains(name),
            TreeRow::Workspace { project, id } => dashboard
                .collapsed_workspaces
                .contains(&(project.clone(), id.clone())),
            TreeRow::Session { .. }
            | TreeRow::ProvisionalSession { .. }
            | TreeRow::ProvisionalWorkspace { .. } => false,
        };
        if collapsed {
            (
                "Expand",
                "Expand the selected project or workspace".into(),
                None,
                Action::Focus,
            )
        } else {
            (
                "Collapse",
                "Collapse the selected project or workspace".into(),
                None,
                Action::Focus,
            )
        }
    } else if let Some(session) = selected.filter(|s| !s.phase.is_live()) {
        // The row outlived its process. Enter is the one key everyone tries, so
        // it leads straight to the recovery the palette already offers.
        let recovery = session.recovery.as_ref();
        let picker = super::palette::native_picker(session);
        let (name, description) = match &session.kind {
            SessionKind::Agent { .. }
                if !picker && recovery.is_none_or(|r| r.unavailable.is_some()) =>
            {
                (
                    "Resume unavailable",
                    format!("Explain why {target} cannot resume its conversation"),
                )
            }
            SessionKind::Agent { .. }
                if picker && recovery.is_none_or(|r| r.unavailable.is_some()) =>
            {
                (
                    "Open native resume picker",
                    format!("Choose a session for {target} in the agent's own resume menu"),
                )
            }
            SessionKind::Agent { .. } if recovery.is_some_and(|r| r.failure.is_some()) => (
                "Retry resume conversation",
                format!(
                    "Resume the exact conversation of {target} in the same row, with confirmation"
                ),
            ),
            SessionKind::Agent { .. } => (
                "Resume conversation",
                format!(
                    "Resume the exact conversation of {target} in the same row, with confirmation"
                ),
            ),
            SessionKind::Terminal => (
                "Reopen shell",
                format!("Reopen {target} in a fresh shell in the same row, with confirmation"),
            ),
        };
        (name, description, None, Action::Reopen)
    } else {
        (
            "Focus",
            format!("Send terminal input to {target}"),
            missing
                .or_else(|| (!running).then_some("session is not running"))
                .or_else(|| selected.and_then(super::assignment_control::session_input_denial))
                .or_else(|| (!dashboard.input_is_allowed()).then_some(WAITING)),
            Action::Focus,
        )
    };
    let groups = vec![
        KeyGroup { title: "Create".into(), keys: vec![
            key_binding("n", "New agent session", "Choose a registered branch, agent harness and model, then optionally enter an initial prompt".into(), Char('n'), Action::NewAgentSession).group('w', "n"),
            key_binding(
                "t",
                "New terminal",
                format!(
                    "Create a terminal in {}",
                    current
                        .map(|workspace| workspace_heading(dashboard, workspace))
                        .unwrap_or_else(|| "the selected workspace".into())
                ),
                KeyCode::Null,
                Action::NewTerminal,
            )
                .unless(current.and_then(|workspace| workspace.warning.as_ref().map(|_| LAUNCH_BLOCKED)))
                .group('w', "t"),
            key_binding("w", "Create branch", format!("Create a worktree for a new branch under {project_target}; opens a form"), Char('w'), Action::CreateWorkspace).unless(dashboard.hierarchy.projects.is_empty().then_some("no project registered")).group('p', "n"),
            key_binding("a", "Register project", "Register a repository and its root workspace; opens a form; keeps the repository".into(), Char('a'), Action::RegisterProject).group('p', "a"),
        ] },
        KeyGroup { title: "Session".into(), keys: vec![
            key_binding("Enter", enter_name, enter_description, Enter, enter_action).unless(enter_disabled).group('t', "Enter"),
            key_binding("H", "Take control", format!("Take human control of {target}; the child keeps running; does not interrupt or archive"), Char('H'), Action::TakeControl).unless(super::assignment_control::transition_denial(selected, true).or_else(|| (!dashboard.focused_pane().is_some_and(|p| dashboard.pane_ready(p))).then_some(WAITING))).once().group('t', "H"),
            key_binding("A", "Return to Pi", format!("Return {target} to Pi pending fresh parent reconciliation; human input stops immediately"), Char('A'), Action::ReturnControl).unless(super::assignment_control::transition_denial(selected, false).or_else(|| (!dashboard.focused_pane().is_some_and(|p| dashboard.pane_ready(p))).then_some(WAITING))).once().group('t', "A"),
            key_binding("p", "Pause", format!("Pause the processes of {target}; no confirmation"), Char('p'), Action::Pause).unless(missing.or_else(|| (!running).then_some("not running"))).group('t', "p"),
            key_binding("r", "Resume", format!("Resume the processes of {target}; no confirmation"), Char('r'), Action::Resume).unless(missing.or_else(|| (!paused).then_some("not paused"))).group('t', "r"),
            key_binding("R", "Mark reviewed", format!("Mark the displayed unread agent response from {target} reviewed; activity and reporting health stay unchanged"), Char('R'), Action::MarkReviewed).unless(missing.or_else(|| selected.and_then(|s| s.unread.as_ref()).is_none().then_some("no unread response"))).once().group('t', "R"),
            key_binding("X", "Close terminal", format!("Archive {target}. Asks for confirmation before stopping live work."), Char('X'), Action::CloseTerminal).unless(missing).group('t', "X"),
            key_binding("[", "Copy screen", format!("Freeze the current screen of {target} for copying; sessions keep running"), Char('['), Action::CopyScreen).unless(missing.or_else(|| (!dashboard.focused_pane().is_some_and(|p| dashboard.pane_ready(p))).then_some(WAITING))).once().group('t', "c"),
            key_binding("PageUp", "History", format!("Read frozen output from {target}; sessions keep running"), PageUp, Action::History).unless(missing.or_else(|| (!dashboard.focused_pane().is_some_and(|p| dashboard.pane_ready(p))).then_some(WAITING))).group('t', "h"),
        ] },
        KeyGroup { title: "View".into(), keys: view },
        KeyGroup { title: "Dashboard".into(), keys: vec![
            key_binding("N", if dashboard.settings.desktop_notifications { "Disable desktop notifications" } else { "Enable desktop notifications" }, "Save notifications through the Server for new agent responses or input requests; no replay".into(), Char('N'), Action::ToggleNotifications).once(),
            key_binding("S", if dashboard.settings.ready_sound { "Disable ready sound" } else { "Enable ready sound" }, if cfg!(target_os = "macos") {
                "Save ready sound through the Server for new agent responses or input requests; requires desktop notifications; choose a sound in Settings; no replay"
            } else {
                "Save ready sound through the Server for new agent responses or input requests, independent of desktop notifications; no replay"
            }.into(), Char('S'), Action::ToggleSound).once(),
            key_binding("L", "Automatic local terminals", format!("Cycle automatic local terminal creation (currently {}); applies to newly provisioned workspaces only", dashboard.settings.automatic_local_terminals.label()), Char('L'), Action::CycleLocalTerminals).once(),
            key_binding("q", "Detach", "Detach this dashboard; the server and every session keep running".into(), Char('q'), Action::Detach),
        ] },
    ];
    #[cfg(target_os = "macos")]
    let groups = {
        let mut groups = groups;
        let checking = dashboard.notification_permission_unconfirmed();
        groups.last_mut().unwrap().keys.insert(
            1,
            key_binding(
                "O",
                if checking {
                    "Check notification permission"
                } else {
                    "Open notification settings"
                },
                if checking {
                    "Check OVRCR's current macOS notification permission once"
                } else {
                    "Open System Settings, then choose Notifications → OVRCR to allow banners"
                }
                .into(),
                Char('O'),
                Action::NotificationSettings,
            )
            .once()
            .bare()
            .unless(if !dashboard.settings.desktop_notifications {
                Some("desktop notifications are disabled")
            } else {
                (!dashboard.notification_recovery_available())
                    .then_some("notification permission does not need recovery")
            }),
        );
        groups
    };
    groups
}

pub(super) fn operator_overlay_footer_lines(
    dashboard: &Dashboard,
    max_width: usize,
) -> Vec<String> {
    use super::operator::OperatorOverlayKeymap;
    use unicode_width::UnicodeWidthStr;

    let typing_prefix = match dashboard.operator_overlay_keymap() {
        Some(
            OperatorOverlayKeymap::ModelPicker
            | OperatorOverlayKeymap::ProviderPicker
            | OperatorOverlayKeymap::SkillPicker,
        ) => Some("Type filter"),
        Some(OperatorOverlayKeymap::TreeBrowse) => Some("Type search"),
        Some(OperatorOverlayKeymap::TreeCustomInstructions) => Some("Type instructions"),
        _ => None,
    };
    let groups = keymap(dashboard);
    let mut coalesced: Vec<(Vec<&'static str>, &'static str)> = Vec::new();
    for binding in groups
        .first()
        .into_iter()
        .flat_map(|group| &group.keys)
        .filter(|b| b.enabled())
    {
        if let Some((keys, prev_name)) = coalesced.last_mut()
            && *prev_name == binding.name
        {
            keys.push(binding.key);
        } else {
            coalesced.push((vec![binding.key], binding.name));
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(prefix) = typing_prefix {
        parts.push(prefix.to_owned());
    }
    for (keys, name) in coalesced {
        parts.push(format!("{} {}", keys.join("/"), name.to_ascii_lowercase()));
    }
    let limit = max_width.max(1);
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        if let Some(last) = lines.last_mut()
            && last.width() + 3 + part.width() <= limit
        {
            last.push_str(" · ");
            last.push_str(&part);
        } else {
            lines.push(part);
        }
    }
    lines
}

#[cfg(test)]
mod agent_search_tests {
    use super::*;

    #[test]
    fn agent_search_binding_is_discoverable_without_intercepting_terminal_s() {
        let mut dashboard = Dashboard::new(ovrcr_protocol::TerminalSize { rows: 24, cols: 80 });
        let binding = dashboard
            .key_binding_for(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            .expect("Browse must expose Agents");
        assert_eq!(binding.name, "Agents");
        assert!(
            binding.group.is_some(),
            "the menu must expose the same action"
        );
        assert!(binding.enabled(), "empty search remains available");
        dashboard.mode = InputMode::Terminal;
        assert!(
            dashboard
                .key_binding_for(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
                .is_none()
        );
    }
}

#[cfg(test)]
mod local_terminals_binding_tests {
    use super::*;

    #[test]
    fn automatic_local_terminals_binding_is_discoverable() {
        let dashboard = Dashboard::new(ovrcr_protocol::TerminalSize { rows: 24, cols: 80 });
        let binding = dashboard
            .key_binding_for(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE))
            .expect("Browse must expose Automatic local terminals");
        assert_eq!(binding.name, "Automatic local terminals");
        assert!(binding.enabled());
        assert_eq!(binding.action, Action::CycleLocalTerminals);
    }

    #[test]
    fn operator_keymap_exposes_ctrl_p_model_in_composer_and_transcript() {
        let mut dashboard = Dashboard::new(ovrcr_protocol::TerminalSize { rows: 24, cols: 80 });
        dashboard.open_operator();
        assert!(
            keymap(&dashboard).into_iter().any(|group| {
                group
                    .keys
                    .iter()
                    .any(|b| b.key == "Ctrl-p" && b.name == "Model")
            }),
            "Operator composer keymap must expose Ctrl-p Model"
        );
        let _ = dashboard.key(KeyCode::Tab);
        assert!(dashboard.operator_transcript_focused());
        assert!(
            keymap(&dashboard).into_iter().any(|group| {
                group
                    .keys
                    .iter()
                    .any(|b| b.key == "Ctrl-p" && b.name == "Model")
            }),
            "Operator transcript keymap must expose Ctrl-p Model"
        );
    }
}

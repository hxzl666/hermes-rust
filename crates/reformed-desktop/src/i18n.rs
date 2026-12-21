// NOTICE: Locale structure and zh-CN / zh-TW bilingual script switching design
// inspired by Mercury (itsflownium/mercury-hermes-rust-rewrite, MIT).
// Implemented from scratch for Reformed Desktop with zh-CN as the default language
// and compile-time exhaustive Chinese string keys.

//! Structured Chinese localization (`zh-CN` default, `zh-TW` selectable) for Reformed Desktop.
//!
//! All user-visible desktop chrome passes through [`t`] or [`select`] rather than
//! scattered hard-coded literals. Chat transcripts, file paths, skill IDs, and
//! protocol tokens remain untouched.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Supported UI languages for Reformed Desktop (`zh-CN` default).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-CN", alias = "zh-Hans", alias = "zh_CN")]
    ZhCn,
    #[serde(rename = "zh-TW", alias = "zh-Hant", alias = "zh_TW")]
    ZhTw,
}

impl Language {
    /// Ordered list of selectable UI languages.
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::ZhTw];

    /// Parses a BCP-47 / POSIX locale tag. Explicit script subtags (`Hans` / `Hant`)
    /// take precedence over regional defaults (`TW` / `HK` / `MO`). Unknown or empty
    /// tags default to [`Language::ZhCn`].
    #[must_use]
    pub fn from_locale(locale: &str) -> Self {
        let tag = locale
            .trim()
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut parts = tag.split(['-', '_']);
        if parts.next() != Some("zh") {
            return Self::ZhCn;
        }
        let mut lang = Self::ZhCn;
        for part in parts {
            match part {
                "hans" => return Self::ZhCn,
                "hant" => return Self::ZhTw,
                "tw" | "hk" | "mo" => lang = Self::ZhTw,
                _ if part.len() <= 1 => break,
                _ => {}
            }
        }
        lang
    }

    /// Detects the preferred language from `REFORMED_LANGUAGE` or `HERMES_LANGUAGE`,
    /// falling back to `LC_ALL` / `LANG`, and defaulting to [`Language::ZhCn`].
    #[must_use]
    pub fn detect() -> Self {
        for var in ["REFORMED_LANGUAGE", "HERMES_LANGUAGE", "LC_ALL", "LANG"] {
            if let Ok(raw) = std::env::var(var) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Self::from_locale(trimmed);
                }
            }
        }
        Self::ZhCn
    }

    /// Canonical BCP-47 tag serialized in preferences.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
        }
    }

    /// Native display name shown in language pickers.
    #[must_use]
    pub const fn native_label(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
        }
    }

    /// Cycles between Simplified and Traditional Chinese.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::ZhCn => Self::ZhTw,
            Self::ZhTw => Self::ZhCn,
        }
    }

    /// Picks the value corresponding to this language.
    #[must_use]
    pub fn pick<T>(self, zh_cn: T, zh_tw: T) -> T {
        match self {
            Self::ZhCn => zh_cn,
            Self::ZhTw => zh_tw,
        }
    }
}

// Reformed Desktop renders strictly on eframe's single UI thread; background bridge and
// RPC worker threads never call i18n helpers. Keeping the active UI language in a
// `thread_local!` in all builds avoids lock overhead in production and isolates parallel
// unit and integration test threads without cross-thread language races.
thread_local! {
    static ACTIVE_LANGUAGE: Cell<Language> = const { Cell::new(Language::ZhCn) };
}

/// Returns the currently active UI language for the current thread.
#[must_use]
pub fn language() -> Language {
    ACTIVE_LANGUAGE.get()
}

/// Updates the active UI language immediately on the current thread.
pub fn set_language(lang: Language) {
    ACTIVE_LANGUAGE.set(lang);
}

/// Selects between a Simplified Chinese and Traditional Chinese value using the active language.
#[must_use]
pub fn select<T>(zh_cn: T, zh_tw: T) -> T {
    language().pick(zh_cn, zh_tw)
}

/// Formats a localized string while preserving Rust compile-time format-string validation.
#[macro_export]
macro_rules! tr_fmt {
    ($cn:literal, $tw:literal $(, $($args:tt)*)?) => {{
        match $crate::i18n::language() {
            $crate::i18n::Language::ZhCn => format!($cn $(, $($args)*)?),
            $crate::i18n::Language::ZhTw => format!($tw $(, $($args)*)?),
        }
    }};
}

const PREFS_FILE: &str = "desktop-preferences.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct DesktopPreferences {
    language: Option<Language>,
}

/// Path to the desktop preferences file under `home`.
#[must_use]
pub fn preferences_path(home: &Path) -> PathBuf {
    home.join(PREFS_FILE)
}

/// Loads the saved language preference under `home`, falling back to [`Language::detect`].
#[must_use]
pub fn load_language_preference(home: &Path) -> Language {
    let path = preferences_path(home);
    let saved = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DesktopPreferences>(&raw).ok())
        .and_then(|prefs| prefs.language);
    saved.unwrap_or_else(Language::detect)
}

/// Saves the selected language preference under `home` without discarding unknown fields.
pub fn save_language_preference(home: &Path, lang: Language) -> Result<(), String> {
    let path = preferences_path(home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    let mut root = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|val| val.as_object().cloned())
        .unwrap_or_default();
    root.insert(
        "language".to_owned(),
        serde_json::Value::String(lang.tag().to_owned()),
    );
    let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .map_err(|e| format!("序列化界面语言设置失败：{e}"))?;
    std::fs::write(&path, serialized).map_err(|e| format!("写入界面语言设置失败：{e}"))
}

/// Compile-time exhaustive UI copy catalog keys for Reformed Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextKey {
    AppTitle,
    Motto,
    NoFontNotice,
    // Navigation
    NavChat,
    NavTerminal,
    NavProposals,
    NavSettings,
    NavAbout,
    Back,
    Refresh,
    Cancel,
    // Theme
    ThemeSystem,
    ThemeLight,
    ThemeDark,
    ThemePrefix,
    // Engine recovery
    Reconnect,
    RestartEngine,
    EngineStatusStarting,
    EngineStatusConnected,
    EngineStatusRestarting,
    EngineStatusStopped,
    EngineDetailStarting,
    // Session toolbar & sidebar
    CurrentSessionDisconnected,
    NewSession,
    NewSessionDisabledHint,
    HistorySessions,
    CollapseHistorySessions,
    HistoryListTitle,
    RefreshList,
    LoadingEllipsis,
    NoHistorySessions,
    SearchSessionsLabel,
    SearchSessionsHint,
    NoMatchingSessions,
    CopyLatestReply,
    CopiedLatestReply,
    RetryLastPrompt,
    RetryDisabledHint,
    // Chat status & transcript
    LifecycleDisconnected,
    LifecycleCreating,
    LifecycleReplaying,
    SubmittingBanner,
    StreamingBanner,
    Acknowledge,
    EmptyChatTitle,
    EmptyChatHint,
    OpenProviderWizard,
    OpenSettings,
    SpeakerUser,
    SpeakerAssistant,
    SpeakerTool,
    SpeakerSystem,
    SpeakerError,
    StatusToolRunning,
    StatusToolDone,
    StatusGenerating,
    StatusFailed,
    ToolGroupRunning,
    ToolGroupComplete,
    ToolGroupExpandHint,
    ToolGroupCollapseHint,
    // Composer
    ComposerLabel,
    ComposerHint,
    Send,
    StopGeneration,
    DisabledOnboarding,
    DisabledNoEngine,
    DisabledDisconnected,
    DisabledCreating,
    DisabledReplaying,
    DisabledStreaming,
    DisabledUncertain,
    ComposerSlashHint,
    // Session controls
    ModelDefault,
    EffortAuto,
    ModelPickerDisabledHint,
    EffortPickerDisabledHint,
    SavingEllipsis,
    NextTurnEffect,
    ChooseModelHeader,
    ChooseEffortHeader,
    EffortNone,
    EffortMinimal,
    EffortLow,
    EffortMedium,
    EffortHigh,
    EffortXHigh,
    EffortMax,
    // Terminal
    TerminalTitle,
    TerminalNoSessionHint,
    TerminalNotOpen,
    TerminalBusy,
    TerminalTruncated,
    TerminalOpen,
    TerminalReconnect,
    TerminalReadOutput,
    TerminalDetach,
    TerminalClose,
    TerminalInputLabel,
    TerminalInputHint,
    TerminalSendInput,
    TerminalEmptyOutput,
    // Proposals / Skills & /learn review
    ProposalsHeading,
    ProposalsEmptyTitle,
    ProposalsEmptyHint,
    ProposalsListLabel,
    ProposalsShelfTitle,
    ProposalsShelfSubtitle,
    LoadMore,
    DiffTruncatedWarning,
    LoadMoreDiff,
    Approve,
    ApproveDisabledHint,
    Reject,
    ProcessingEllipsis,
    LearnDraftCardTitle,
    LearnDraftCardHint,
    LearnDescriptionLabel,
    LearnDescriptionHint,
    LearnTargetSkillLabel,
    LearnTargetSkillHint,
    LearnDraftSubmit,
    ProposalStatusNewSkill,
    ProposalStatusUpdateSkill,
    // Settings
    SettingsHeading,
    SettingsAppearanceCard,
    SettingsThemeLabel,
    SettingsLanguageLabel,
    SettingsLanguageHint,
    SettingsFontReady,
    SettingsModelCard,
    SettingsModelDefaultGateway,
    SettingsConfigureProvider,
    SettingsEngineCard,
    SettingsModeOwned,
    SettingsModeShared,
    SettingsModeDetached,
    SettingsOfflinePreview,
    SettingsCapabilitiesCard,
    SettingsCapabilitiesIntro,
    SettingsBadgeUnavailable,
    // Onboarding
    OnboardingTitle,
    OnboardingSubtitle,
    OnboardingStepSelect,
    OnboardingStepCredentials,
    OnboardingStepVerify,
    OnboardingLocalOllama,
    OnboardingLocalOllamaDesc,
    OnboardingOpenAiDesc,
    OnboardingAnthropicDesc,
    OnboardingOpenRouterDesc,
    OnboardingCloudBlocked,
    OnboardingVerifying,
    OnboardingLocalEndpointLabel,
    OnboardingApiKeyLabel,
    OnboardingOptionalModelLabel,
    OnboardingVerifyAndContinue,
}

impl TextKey {
    /// Complete slice of every defined key, verified by unit tests.
    pub const ALL: &'static [Self] = &[
        Self::AppTitle,
        Self::Motto,
        Self::NoFontNotice,
        Self::NavChat,
        Self::NavTerminal,
        Self::NavProposals,
        Self::NavSettings,
        Self::NavAbout,
        Self::Back,
        Self::Refresh,
        Self::Cancel,
        Self::ThemeSystem,
        Self::ThemeLight,
        Self::ThemeDark,
        Self::ThemePrefix,
        Self::Reconnect,
        Self::RestartEngine,
        Self::EngineStatusStarting,
        Self::EngineStatusConnected,
        Self::EngineStatusRestarting,
        Self::EngineStatusStopped,
        Self::EngineDetailStarting,
        Self::CurrentSessionDisconnected,
        Self::NewSession,
        Self::NewSessionDisabledHint,
        Self::HistorySessions,
        Self::CollapseHistorySessions,
        Self::HistoryListTitle,
        Self::RefreshList,
        Self::LoadingEllipsis,
        Self::NoHistorySessions,
        Self::SearchSessionsLabel,
        Self::SearchSessionsHint,
        Self::NoMatchingSessions,
        Self::CopyLatestReply,
        Self::CopiedLatestReply,
        Self::RetryLastPrompt,
        Self::RetryDisabledHint,
        Self::LifecycleDisconnected,
        Self::LifecycleCreating,
        Self::LifecycleReplaying,
        Self::SubmittingBanner,
        Self::StreamingBanner,
        Self::Acknowledge,
        Self::EmptyChatTitle,
        Self::EmptyChatHint,
        Self::OpenProviderWizard,
        Self::OpenSettings,
        Self::SpeakerUser,
        Self::SpeakerAssistant,
        Self::SpeakerTool,
        Self::SpeakerSystem,
        Self::SpeakerError,
        Self::StatusToolRunning,
        Self::StatusToolDone,
        Self::StatusGenerating,
        Self::StatusFailed,
        Self::ToolGroupRunning,
        Self::ToolGroupComplete,
        Self::ToolGroupExpandHint,
        Self::ToolGroupCollapseHint,
        Self::ComposerLabel,
        Self::ComposerHint,
        Self::Send,
        Self::StopGeneration,
        Self::DisabledOnboarding,
        Self::DisabledNoEngine,
        Self::DisabledDisconnected,
        Self::DisabledCreating,
        Self::DisabledReplaying,
        Self::DisabledStreaming,
        Self::DisabledUncertain,
        Self::ComposerSlashHint,
        Self::ModelDefault,
        Self::EffortAuto,
        Self::ModelPickerDisabledHint,
        Self::EffortPickerDisabledHint,
        Self::SavingEllipsis,
        Self::NextTurnEffect,
        Self::ChooseModelHeader,
        Self::ChooseEffortHeader,
        Self::EffortNone,
        Self::EffortMinimal,
        Self::EffortLow,
        Self::EffortMedium,
        Self::EffortHigh,
        Self::EffortXHigh,
        Self::EffortMax,
        Self::TerminalTitle,
        Self::TerminalNoSessionHint,
        Self::TerminalNotOpen,
        Self::TerminalBusy,
        Self::TerminalTruncated,
        Self::TerminalOpen,
        Self::TerminalReconnect,
        Self::TerminalReadOutput,
        Self::TerminalDetach,
        Self::TerminalClose,
        Self::TerminalInputLabel,
        Self::TerminalInputHint,
        Self::TerminalSendInput,
        Self::TerminalEmptyOutput,
        Self::ProposalsHeading,
        Self::ProposalsEmptyTitle,
        Self::ProposalsEmptyHint,
        Self::ProposalsListLabel,
        Self::ProposalsShelfTitle,
        Self::ProposalsShelfSubtitle,
        Self::LoadMore,
        Self::DiffTruncatedWarning,
        Self::LoadMoreDiff,
        Self::Approve,
        Self::ApproveDisabledHint,
        Self::Reject,
        Self::ProcessingEllipsis,
        Self::LearnDraftCardTitle,
        Self::LearnDraftCardHint,
        Self::LearnDescriptionLabel,
        Self::LearnDescriptionHint,
        Self::LearnTargetSkillLabel,
        Self::LearnTargetSkillHint,
        Self::LearnDraftSubmit,
        Self::ProposalStatusNewSkill,
        Self::ProposalStatusUpdateSkill,
        Self::SettingsHeading,
        Self::SettingsAppearanceCard,
        Self::SettingsThemeLabel,
        Self::SettingsLanguageLabel,
        Self::SettingsLanguageHint,
        Self::SettingsFontReady,
        Self::SettingsModelCard,
        Self::SettingsModelDefaultGateway,
        Self::SettingsConfigureProvider,
        Self::SettingsEngineCard,
        Self::SettingsModeOwned,
        Self::SettingsModeShared,
        Self::SettingsModeDetached,
        Self::SettingsOfflinePreview,
        Self::SettingsCapabilitiesCard,
        Self::SettingsCapabilitiesIntro,
        Self::SettingsBadgeUnavailable,
        Self::OnboardingTitle,
        Self::OnboardingSubtitle,
        Self::OnboardingStepSelect,
        Self::OnboardingStepCredentials,
        Self::OnboardingStepVerify,
        Self::OnboardingLocalOllama,
        Self::OnboardingLocalOllamaDesc,
        Self::OnboardingOpenAiDesc,
        Self::OnboardingAnthropicDesc,
        Self::OnboardingOpenRouterDesc,
        Self::OnboardingCloudBlocked,
        Self::OnboardingVerifying,
        Self::OnboardingLocalEndpointLabel,
        Self::OnboardingApiKeyLabel,
        Self::OnboardingOptionalModelLabel,
        Self::OnboardingVerifyAndContinue,
    ];
}

/// Returns the `(zh-CN, zh-TW)` copy pair for `key`.
#[must_use]
pub const fn lookup(key: TextKey) -> (&'static str, &'static str) {
    match key {
        TextKey::AppTitle => ("Hermes 桌面端", "Hermes 桌面端"),
        TextKey::Motto => (
            "持续革新，常新常改（Semper reformanda）。",
            "持續革新，常新常改（Semper reformanda）。",
        ),
        TextKey::NoFontNotice => (
            crate::fonts::NO_FONT_MESSAGE,
            "未偵測到可用的系統字體，文字可能無法正常顯示。請安裝 Noto Sans CJK TC、微軟正黑體或 DejaVu Sans 等常用字體後重啟 Hermes 桌面端。",
        ),
        TextKey::NavChat => ("对话", "對話"),
        TextKey::NavTerminal => ("终端", "終端"),
        TextKey::NavProposals => ("技能提案", "技能提案"),
        TextKey::NavSettings => ("设置", "設定"),
        TextKey::NavAbout => ("关于", "關於"),
        TextKey::Back => ("返回", "返回"),
        TextKey::Refresh => ("刷新", "重新整理"),
        TextKey::Cancel => ("取消", "取消"),
        TextKey::ThemeSystem => ("跟随系统", "跟隨系統"),
        TextKey::ThemeLight => ("浅色", "淺色"),
        TextKey::ThemeDark => ("深色", "深色"),
        TextKey::ThemePrefix => ("外观：", "外觀："),
        TextKey::Reconnect => ("重新连接", "重新連線"),
        TextKey::RestartEngine => ("重启引擎", "重啟引擎"),
        TextKey::EngineStatusStarting => ("启动中", "啟動中"),
        TextKey::EngineStatusConnected => ("已连接", "已連線"),
        TextKey::EngineStatusRestarting => ("重启中", "重啟中"),
        TextKey::EngineStatusStopped => ("已停止", "已停止"),
        TextKey::EngineDetailStarting => ("正在启动本地引擎", "正在啟動本機引擎"),
        TextKey::CurrentSessionDisconnected => ("当前会话：未连接", "目前工作階段：未連線"),
        TextKey::NewSession => ("新建会话", "新建工作階段"),
        TextKey::NewSessionDisabledHint => (
            "会话空闲且已连接时可新建会话",
            "工作階段空閒且已連線時可新建工作階段",
        ),
        TextKey::HistorySessions => ("历史会话", "歷史工作階段"),
        TextKey::CollapseHistorySessions => ("收起历史会话", "收合歷史工作階段"),
        TextKey::HistoryListTitle => ("历史会话列表", "歷史工作階段清單"),
        TextKey::RefreshList => ("刷新列表", "重新整理清單"),
        TextKey::LoadingEllipsis => ("正在加载…", "正在載入…"),
        TextKey::NoHistorySessions => ("暂无可恢复的历史会话。", "暫無可復原的歷史工作階段。"),
        TextKey::SearchSessionsLabel => ("搜索会话", "搜尋工作階段"),
        TextKey::SearchSessionsHint => ("按标题或会话 ID 筛选…", "依標題或工作階段 ID 篩選…"),
        TextKey::NoMatchingSessions => ("没有匹配该筛选条件的会话。", "沒有符合該篩選條件的工作階段。"),
        TextKey::CopyLatestReply => ("复制最新回复", "複製最新回覆"),
        TextKey::CopiedLatestReply => ("已复制最新回复", "已複製最新回覆"),
        TextKey::RetryLastPrompt => ("重试上一条", "重試上一則"),
        TextKey::RetryDisabledHint => ("当前回合结束且空闲时可重试", "目前回合結束且空閒時可重試"),
        TextKey::LifecycleDisconnected => ("会话已断开", "工作階段已中斷連線"),
        TextKey::LifecycleCreating => ("正在创建会话…", "正在建立工作階段…"),
        TextKey::LifecycleReplaying => ("正在恢复会话事件…", "正在復原工作階段事件…"),
        TextKey::SubmittingBanner => ("正在提交消息至网关，请稍候…", "正在提交訊息至閘道，請稍候…"),
        TextKey::StreamingBanner => (
            "助手正在生成回复…可随时点击「停止生成」中断，或预选下一轮模型与推理强度。",
            "助手正在產生回覆…可隨時點擊「停止產生」中斷，或預選下一輪模型與推理強度。",
        ),
        TextKey::Acknowledge => ("已知悉", "已知悉"),
        TextKey::EmptyChatTitle => ("暂无对话消息", "暫無對話訊息"),
        TextKey::EmptyChatHint => (
            "在下方输入框键入问题并按 Enter 发送，或点击上方「历史会话」恢复过往对话。",
            "在下方輸入框鍵入問題並按 Enter 傳送，或點擊上方「歷史工作階段」復原過往對話。",
        ),
        TextKey::OpenProviderWizard => ("打开服务商向导", "開啟服務商精靈"),
        TextKey::OpenSettings => ("打开设置", "開啟設定"),
        TextKey::SpeakerUser => ("我", "我"),
        TextKey::SpeakerAssistant => ("助手", "助手"),
        TextKey::SpeakerTool => ("工具", "工具"),
        TextKey::SpeakerSystem => ("系统", "系統"),
        TextKey::SpeakerError => ("错误", "錯誤"),
        TextKey::StatusToolRunning => ("执行中…", "執行中…"),
        TextKey::StatusToolDone => ("已完成", "已完成"),
        TextKey::StatusGenerating => ("生成中…", "產生中…"),
        TextKey::StatusFailed => ("失败", "失敗"),
        TextKey::ToolGroupRunning => ("工具活动执行中", "工具活動執行中"),
        TextKey::ToolGroupComplete => ("工具活动", "工具活動"),
        TextKey::ToolGroupExpandHint => ("展开详情", "展開詳情"),
        TextKey::ToolGroupCollapseHint => ("收起详情", "收合詳情"),
        TextKey::ComposerLabel => ("输入消息", "輸入訊息"),
        TextKey::ComposerHint => (
            "输入消息…（Enter 发送，Shift+Enter 换行）",
            "輸入訊息…（Enter 傳送，Shift+Enter 換行）",
        ),
        TextKey::Send => ("发送", "傳送"),
        TextKey::StopGeneration => ("停止生成", "停止產生"),
        TextKey::DisabledOnboarding => (
            "请先完成模型服务商配置后再发送消息。",
            "請先完成模型服務商設定後再傳送訊息。",
        ),
        TextKey::DisabledNoEngine => ("尚未连接到本地引擎，暂无法发送。", "尚未連線至本機引擎，暫無法傳送。"),
        TextKey::DisabledDisconnected => (
            "会话已断开，请点击顶部「重新连接」。",
            "工作階段已中斷連線，請點擊頂部「重新連線」。",
        ),
        TextKey::DisabledCreating => ("正在初始化会话，请稍候…", "正在初始化工作階段，請稍候…"),
        TextKey::DisabledReplaying => ("正在同步会话历史，请稍候…", "正在同步工作階段歷史，請稍候…"),
        TextKey::DisabledStreaming => (
            "当前回复进行中，可点击「停止生成」中断。",
            "目前回覆進行中，可點擊「停止產生」中斷。",
        ),
        TextKey::DisabledUncertain => (
            "上次发送结果未确认，请先核实后点击上方「已知悉」。",
            "上次傳送結果未確認，請先核實後點擊上方「已知悉」。",
        ),
        TextKey::ComposerSlashHint => (
            "提示：支持在「技能提案」页直接通过 /learn 起草待审阅技能",
            "提示：支援在「技能提案」頁直接透過 /learn 起草待審閱技能",
        ),
        TextKey::ModelDefault => ("默认", "預設"),
        TextKey::EffortAuto => ("自动", "自動"),
        TextKey::ModelPickerDisabledHint => (
            "连接会话并加载模型列表后可切换",
            "連線工作階段並載入模型清單後可切換",
        ),
        TextKey::EffortPickerDisabledHint => (
            "连接会话后可调整推理强度",
            "連線工作階段後可調整推理強度",
        ),
        TextKey::SavingEllipsis => ("正在保存…", "正在儲存…"),
        TextKey::NextTurnEffect => ("下轮生效", "下輪生效"),
        TextKey::ChooseModelHeader => (
            "选择会话默认模型（下一轮对话生效）",
            "選擇工作階段預設模型（下一輪對話生效）",
        ),
        TextKey::ChooseEffortHeader => (
            "选择推理强度（下一轮对话生效）",
            "選擇推理強度（下一輪對話生效）",
        ),
        TextKey::EffortNone => ("关闭 (none)", "關閉 (none)"),
        TextKey::EffortMinimal => ("极低 (minimal)", "極低 (minimal)"),
        TextKey::EffortLow => ("低 (low)", "低 (low)"),
        TextKey::EffortMedium => ("中 (medium)", "中 (medium)"),
        TextKey::EffortHigh => ("高 (high)", "高 (high)"),
        TextKey::EffortXHigh => ("极高 (xhigh)", "極高 (xhigh)"),
        TextKey::EffortMax => ("最大 (max)", "最大 (max)"),
        TextKey::TerminalTitle => ("嵌入式终端", "嵌入式終端"),
        TextKey::TerminalNoSessionHint => (
            "当前尚未建立可用会话。待引擎连接并完成会话初始化后，即可在此打开本地 PTY 终端。",
            "目前尚未建立可用工作階段。待引擎連線並完成工作階段初始化後，即可在此開啟本機 PTY 終端。",
        ),
        TextKey::TerminalNotOpen => ("尚未打开终端会话", "尚未開啟終端工作階段"),
        TextKey::TerminalBusy => ("通信中…", "通訊中…"),
        TextKey::TerminalTruncated => (
            "较早的终端输出已超出 256 KiB 环形缓冲区并被截断。",
            "較早的終端輸出已超出 256 KiB 環形緩衝區並被截斷。",
        ),
        TextKey::TerminalOpen => ("打开终端", "開啟終端"),
        TextKey::TerminalReconnect => ("重新连接终端", "重新連線終端"),
        TextKey::TerminalReadOutput => ("读取输出", "讀取輸出"),
        TextKey::TerminalDetach => ("断开终端", "中斷終端"),
        TextKey::TerminalClose => ("关闭终端", "關閉終端"),
        TextKey::TerminalInputLabel => ("终端输入", "終端輸入"),
        TextKey::TerminalInputHint => ("输入命令后点击发送…", "輸入指令後點擊傳送…"),
        TextKey::TerminalSendInput => ("发送命令", "傳送指令"),
        TextKey::TerminalEmptyOutput => ("（暂无终端输出）", "（暫無終端輸出）"),
        TextKey::ProposalsHeading => ("待审核技能提案", "待審核技能提案"),
        TextKey::ProposalsEmptyTitle => ("暂无待审核的技能提案。", "暫無待審核的技能提案。"),
        TextKey::ProposalsEmptyHint => (
            "当代理或 /learn 命令生成技能草案后，可在此以纯文本逐行核对差异并批准或拒绝。未经批准的提案不会生效。",
            "當代理或 /learn 指令產生技能草案後，可在此以純文字逐行核對差異並核准或拒絕。未經核准的提案不會生效。",
        ),
        TextKey::ProposalsListLabel => ("提案列表", "提案清單"),
        TextKey::ProposalsShelfTitle => ("等待您的审阅", "等待您的審閱"),
        TextKey::ProposalsShelfSubtitle => (
            "以下技能草案处于待审阅状态，仅在您核对精确修订版本并点击「批准」后才会生效。",
            "以下技能草案處於待審閱狀態，僅在您核對精確修訂版本並點擊「核准」後才會生效。",
        ),
        TextKey::LoadMore => ("加载更多", "載入更多"),
        TextKey::DiffTruncatedWarning => (
            "差异内容已截断——请先加载完整差异后再批准。",
            "差異內容已截斷——請先載入完整差異後再核准。",
        ),
        TextKey::LoadMoreDiff => ("加载更多差异", "載入更多差異"),
        TextKey::Approve => ("批准", "核准"),
        TextKey::ApproveDisabledHint => (
            "需加载完整差异且空闲时才可批准",
            "需載入完整差異且空閒時才可核准",
        ),
        TextKey::Reject => ("拒绝", "拒絕"),
        TextKey::ProcessingEllipsis => ("处理中…", "處理中…"),
        TextKey::LearnDraftCardTitle => ("通过 /learn 起草待审阅技能", "透過 /learn 起草待審閱技能"),
        TextKey::LearnDraftCardHint => (
            "输入要沉淀的经验或流程，系统会先生成待审阅提案，核对差异并批准后才写入生效技能库。",
            "輸入要沉澱的經驗或流程，系統會先產生待審閱提案，核對差異並核准後才寫入生效技能庫。",
        ),
        TextKey::LearnDescriptionLabel => ("技能经验描述", "技能經驗描述"),
        TextKey::LearnDescriptionHint => (
            "例如：发布前先运行 cargo fmt 与定向单测，再输出测试计数…",
            "例如：發佈前先執行 cargo fmt 與定向單元測試，再輸出測試計數…",
        ),
        TextKey::LearnTargetSkillLabel => ("目标技能名（可选）", "目標技能名（可選）"),
        TextKey::LearnTargetSkillHint => ("留空自动生成技能标识", "留空自動產生技能識別碼"),
        TextKey::LearnDraftSubmit => ("起草技能提案", "起草技能提案"),
        TextKey::ProposalStatusNewSkill => ("新建技能", "新建技能"),
        TextKey::ProposalStatusUpdateSkill => ("更新技能", "更新技能"),
        TextKey::SettingsHeading => ("桌面端设置", "桌面端設定"),
        TextKey::SettingsAppearanceCard => ("外观与字体", "外觀與字體"),
        TextKey::SettingsThemeLabel => ("配色主题：", "配色主題："),
        TextKey::SettingsLanguageLabel => ("界面语言：", "介面語言："),
        TextKey::SettingsLanguageHint => (
            "切换后立即生效；默认简体中文（zh-CN），支持繁體中文（zh-TW）。",
            "切換後立即生效；預設簡體中文（zh-CN），支援繁體中文（zh-TW）。",
        ),
        TextKey::SettingsFontReady => (
            "系统字体已就绪（自动匹配中文字体与符号回退链）。",
            "系統字體已就緒（自動配對中文字體與符號回退鏈）。",
        ),
        TextKey::SettingsModelCard => ("模型与服务商", "模型與服務商"),
        TextKey::SettingsModelDefaultGateway => ("默认（跟随网关配置）", "預設（跟隨閘道設定）"),
        TextKey::SettingsConfigureProvider => ("配置模型服务商与凭据", "設定模型服務商與憑證"),
        TextKey::SettingsEngineCard => ("引擎与网关连接", "引擎與閘道連線"),
        TextKey::SettingsModeOwned => (
            "连接模式：独立本地引擎（随桌面窗口启停）",
            "連線模式：獨立本機引擎（隨桌面視窗啟停）",
        ),
        TextKey::SettingsModeShared => (
            "连接模式：共享持久化网关（关闭窗口后保持运行）",
            "連線模式：共享持久化閘道（關閉視窗後保持執行）",
        ),
        TextKey::SettingsModeDetached => ("连接模式：未挂载引擎桥接", "連線模式：未掛載引擎橋接"),
        TextKey::SettingsOfflinePreview => (
            "当前处于离线预览状态，未连接后端网关。",
            "目前處於離線預覽狀態，未連線後端閘道。",
        ),
        TextKey::SettingsCapabilitiesCard => ("官方扩展能力支持状态", "官方擴充能力支援狀態"),
        TextKey::SettingsCapabilitiesIntro => (
            "以下官方桌面/控制台能力在当前 Rust 网关协议中尚未提供对应接口，已明确标示为不可用：",
            "以下官方桌面/控制台能力在目前 Rust 閘道協定中尚未提供對應介面，已明確標示為不可用：",
        ),
        TextKey::SettingsBadgeUnavailable => ("未接入", "未接入"),
        TextKey::OnboardingTitle => ("配置模型服务商", "設定模型服務商"),
        TextKey::OnboardingSubtitle => (
            "选择本地代理连接模型的方式，完成凭据校验后即可开始对话。",
            "選擇本機代理連線模型的方式，完成憑證校驗後即可開始對話。",
        ),
        TextKey::OnboardingStepSelect => ("1. 选择服务商", "1. 選擇服務商"),
        TextKey::OnboardingStepCredentials => ("2. 填写凭据", "2. 填寫憑證"),
        TextKey::OnboardingStepVerify => ("3. 校验连接", "3. 校驗連線"),
        TextKey::OnboardingLocalOllama => ("本地 Ollama（推荐）", "本機 Ollama（推薦）"),
        TextKey::OnboardingLocalOllamaDesc => (
            "连接本机回环地址运行的 Ollama，无需云端 API 密钥",
            "連線本機迴環位址執行的 Ollama，無需雲端 API 金鑰",
        ),
        TextKey::OnboardingOpenAiDesc => (
            "使用 OpenAI API 密钥接入 GPT 系列模型",
            "使用 OpenAI API 金鑰接入 GPT 系列模型",
        ),
        TextKey::OnboardingAnthropicDesc => (
            "使用 Anthropic API 密钥接入 Claude 系列模型",
            "使用 Anthropic API 金鑰接入 Claude 系列模型",
        ),
        TextKey::OnboardingOpenRouterDesc => (
            "使用 OpenRouter API 密钥接入多家云端模型",
            "使用 OpenRouter API 金鑰接入多家雲端模型",
        ),
        TextKey::OnboardingCloudBlocked => (
            "当前云端外联策略已禁用远程端点校验，请改用本机回环 Ollama 端点继续。",
            "目前雲端外連策略已停用遠端端點校驗，請改用本機迴環 Ollama 端點繼續。",
        ),
        TextKey::OnboardingVerifying => ("正在校验服务商连接…", "正在校驗服務商連線…"),
        TextKey::OnboardingLocalEndpointLabel => (
            "本地端点地址（由网关配置）",
            "本機端點位址（由閘道設定）",
        ),
        TextKey::OnboardingApiKeyLabel => ("API 密钥", "API 金鑰"),
        TextKey::OnboardingOptionalModelLabel => ("默认模型（可选）", "預設模型（可選）"),
        TextKey::OnboardingVerifyAndContinue => ("校验并继续", "校驗並繼續"),
    }
}

/// Translates `key` for the currently active [`Language`].
#[must_use]
pub fn t(key: TextKey) -> &'static str {
    let (cn, tw) = lookup(key);
    language().pick(cn, tw)
}

/// Translates `key` for an explicit [`Language`].
#[must_use]
pub const fn t_for(lang: Language, key: TextKey) -> &'static str {
    let (cn, tw) = lookup(key);
    match lang {
        Language::ZhCn => cn,
        Language::ZhTw => tw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_parsing_defaults_to_zh_cn_and_honors_script_precedence() {
        for tag in [
            "",
            "en",
            "en-US",
            "zh",
            "zh-CN",
            "zh_CN.UTF-8",
            "zh-Hans-HK",
        ] {
            assert_eq!(Language::from_locale(tag), Language::ZhCn, "{tag}");
        }
        for tag in [
            "zh-TW",
            "zh_TW.UTF-8",
            "zh-HK",
            "zh-MO",
            "zh-Hant",
            "zh-Hant-CN",
        ] {
            assert_eq!(Language::from_locale(tag), Language::ZhTw, "{tag}");
        }
    }

    #[test]
    fn every_key_has_non_empty_chinese_in_both_scripts() {
        let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        for &key in TextKey::ALL {
            let (cn, tw) = lookup(key);
            assert!(!cn.trim().is_empty(), "empty zh-CN for {key:?}");
            assert!(!tw.trim().is_empty(), "empty zh-TW for {key:?}");
            assert!(has_cjk(cn), "zh-CN lacks CJK for {key:?}: {cn:?}");
            assert!(has_cjk(tw), "zh-TW lacks CJK for {key:?}: {tw:?}");
        }
    }

    #[test]
    fn language_preference_persists_and_preserves_other_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = preferences_path(dir.path());
        std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();

        save_language_preference(dir.path(), Language::ZhTw).unwrap();
        assert_eq!(load_language_preference(dir.path()), Language::ZhTw);

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["theme"], "dark");
        assert_eq!(raw["language"], "zh-TW");

        save_language_preference(dir.path(), Language::ZhCn).unwrap();
        assert_eq!(load_language_preference(dir.path()), Language::ZhCn);
    }
}

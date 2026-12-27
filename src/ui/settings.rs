//! 설정 탭: 화면(테마), HTTPS(로컬 인증기관), 정보.

use iced::{
    widget::{column, row, Space},
    Element, Task,
};

use super::theme::{self, Icon, Kind, Tone, btn, chip, group, muted, section_label, segmented, setting_row, switch};
use crate::domain::apache::{renew_certs, set_https};
use crate::domain::settings::{LangMode, ThemeMode, data_dir, load_settings, save_settings};
use crate::i18n::{self, Lang, tr};
use crate::domain::tls::{ca_cert_path, ca_exists};
use crate::platform::{ca_trusted, open_local_path, open_url, system_prefers_dark};

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    SetTheme(ThemeMode),
    SetLang(LangMode),
    SetScale(u8),
    /// 시스템 테마를 따를 때 OS 설정이 바뀌었는지 주기적으로 본다
    CheckSystemTheme,
    SetHttps(bool),
    HttpsSet(Result<Vec<String>, String>),
    RenewCerts,
    CertsRenewed(Vec<String>),
    OpenDataDir,
    OpenSite,
    // 후원
    ToggleKakaoQr,
    OpenKakaoPay,
    CopyKakaoPay,
    OpenPayPal,
    CopyLog(String),
    SetAutostart(bool),
    SetLaunchAtLogin(bool),
    SetApi(bool),
    NewApiToken,
    /// 클립보드에 넣고 "복사했습니다" 표시
    Copy(String, &'static str),
}

/// 후원 링크 — mac-fan-control 과 같다
pub const KAKAOPAY_URL: &str = "https://qr.kakaopay.com/Ej7jeAAOU";
pub const PAYPAL_URL: &str = "https://paypal.me/eond";

pub struct SettingsState {
    /// 카카오페이 QR 을 펼쳤는지
    show_kakao_qr: bool,
    kakao_copied: bool,
    theme: ThemeMode,
    lang: LangMode,
    scale: u8,
    https: bool,
    autostart: bool,
    launch_at_login: bool,
    /// 로그인 항목 등록 실패 메시지
    startup_error: Option<String>,
    api_on: bool,
    api_token: String,
    api_error: Option<String>,
    /// 방금 복사한 항목 이름
    copied: Option<&'static str>,
    ca_trusted: bool,
    https_busy: bool,
    https_log: Vec<String>,
}

/// 저장된 언어 설정을 적용한다 (시스템이면 OS 언어)
pub fn apply_lang(mode: LangMode) {
    i18n::set_lang(match mode {
        LangMode::Ko => Lang::Ko,
        LangMode::En => Lang::En,
        LangMode::Ja => Lang::Ja,
        LangMode::System => i18n::from_locale(&crate::platform::system_language()),
    });
}

/// 저장된 테마 설정을 실제 다크/라이트로 바꿔 적용한다.
pub fn apply_theme(mode: ThemeMode) {
    theme::set_dark(match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_prefers_dark(),
    });
}

impl SettingsState {
    pub fn new() -> Self {
        let s = load_settings();
        apply_theme(s.theme);
        apply_lang(s.lang);
        theme::set_scale(s.scale_percent());
        let mut api_error = None;
        if s.api_enabled && !s.api_token.is_empty() {
            if let Err(e) = crate::api::start(crate::api::DEFAULT_PORT, s.api_token.clone()) {
                api_error = Some(e);
            }
        }
        Self {
            api_on: s.api_enabled,
            api_token: s.api_token.clone(),
            api_error,
            copied: None,
            show_kakao_qr: false,
            kakao_copied: false,
            theme: s.theme,
            lang: s.lang,
            scale: s.scale_percent(),
            https: s.https,
            autostart: s.autostart_services,
            launch_at_login: crate::platform::launch_at_login(),
            startup_error: None,
            ca_trusted: ca_exists() && ca_trusted(&ca_cert_path()),
            https_busy: false,
            https_log: Vec::new(),
        }
    }

    /// 사이드바 [후원하기] — 설정 탭의 카카오페이 QR 을 펼친 채로 보여준다
    pub fn open_donate(&mut self) {
        self.show_kakao_qr = true;
    }

    pub fn https_on(&self) -> bool {
        self.https
    }

    fn refresh(&mut self) {
        self.https = load_settings().https;
        self.ca_trusted = ca_exists() && ca_trusted(&ca_cert_path());
    }

    pub fn update(&mut self, msg: SettingsMessage) -> Task<SettingsMessage> {
        match msg {
            SettingsMessage::SetTheme(mode) => {
                self.theme = mode;
                apply_theme(mode);
                let mut s = load_settings();
                s.theme = mode;
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::SetLang(mode) => {
                self.lang = mode;
                apply_lang(mode);
                let mut s = load_settings();
                s.lang = mode;
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::SetScale(pct) => {
                self.scale = pct;
                theme::set_scale(pct);
                let mut s = load_settings();
                s.ui_scale = pct;
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::CheckSystemTheme => {
                if self.theme == ThemeMode::System {
                    apply_theme(ThemeMode::System);
                }
                Task::none()
            }
            SettingsMessage::SetHttps(on) => {
                self.https_busy = true;
                self.https_log.clear();
                Task::perform(
                    async move { tokio::task::spawn_blocking(move || set_https(on)).await.unwrap_or_else(|e| Err(e.to_string())) },
                    SettingsMessage::HttpsSet,
                )
            }
            SettingsMessage::HttpsSet(result) => {
                self.https_busy = false;
                match result {
                    Ok(log) => self.https_log = log,
                    Err(e) => self.https_log = vec![format!("✗ {e}")],
                }
                self.refresh();
                Task::none()
            }
            SettingsMessage::RenewCerts => Task::perform(
                async { tokio::task::spawn_blocking(renew_certs).await.unwrap_or_default() },
                SettingsMessage::CertsRenewed,
            ),
            SettingsMessage::CertsRenewed(log) => {
                if !log.is_empty() {
                    self.https_log = log;
                }
                Task::none()
            }
            SettingsMessage::OpenDataDir => {
                open_local_path(&data_dir());
                Task::none()
            }
            SettingsMessage::ToggleKakaoQr => {
                self.show_kakao_qr = !self.show_kakao_qr;
                self.kakao_copied = false;
                Task::none()
            }
            SettingsMessage::OpenKakaoPay => {
                open_url(KAKAOPAY_URL);
                Task::none()
            }
            SettingsMessage::CopyKakaoPay => {
                self.kakao_copied = true;
                iced::clipboard::write(KAKAOPAY_URL.to_string())
            }
            SettingsMessage::CopyLog(s) => iced::clipboard::write(s),
            SettingsMessage::SetApi(on) => {
                let mut s = load_settings();
                if on && s.api_token.is_empty() {
                    s.api_token = crate::api::new_token();
                }
                self.api_error = None;
                if on {
                    if let Err(e) = crate::api::start(crate::api::DEFAULT_PORT, s.api_token.clone()) {
                        self.api_error = Some(e);
                    }
                } else {
                    crate::api::stop();
                }
                s.api_enabled = on && self.api_error.is_none();
                self.api_on = s.api_enabled;
                self.api_token = s.api_token.clone();
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::NewApiToken => {
                let mut s = load_settings();
                s.api_token = crate::api::new_token();
                if s.api_enabled {
                    if let Err(e) = crate::api::start(crate::api::DEFAULT_PORT, s.api_token.clone()) {
                        self.api_error = Some(e);
                    }
                }
                self.api_token = s.api_token.clone();
                self.copied = None;
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::Copy(text, what) => {
                self.copied = Some(what);
                iced::clipboard::write(text)
            }
            SettingsMessage::SetAutostart(on) => {
                self.autostart = on;
                let mut s = load_settings();
                s.autostart_services = on;
                let _ = save_settings(&s);
                Task::none()
            }
            SettingsMessage::SetLaunchAtLogin(on) => {
                match crate::platform::set_launch_at_login(on) {
                    Ok(()) => self.startup_error = None,
                    Err(e) => self.startup_error = Some(e),
                }
                self.launch_at_login = crate::platform::launch_at_login();
                Task::none()
            }
            SettingsMessage::OpenPayPal => {
                open_url(PAYPAL_URL);
                Task::none()
            }
            SettingsMessage::OpenSite => {
                open_url("https://eond.com");
                Task::none()
            }
        }
    }

    pub fn view(&self) -> Element<'_, SettingsMessage> {
        let screen = group(vec![
            setting_row(
                tr("테마"),
                None,
                segmented(
                    &[(ThemeMode::Dark, tr("다크")), (ThemeMode::Light, tr("라이트")), (ThemeMode::System, tr("시스템"))],
                    &self.theme,
                    SettingsMessage::SetTheme,
                ),
            ),
            // 언어 이름은 번역하지 않는다 — 모르는 언어 화면에서도 자기 언어를 찾을 수 있게 ("시스템"만 번역)
            setting_row(
                tr("언어"),
                None,
                segmented(
                    &[(LangMode::System, tr("시스템")), (LangMode::Ko, "한국어"), (LangMode::En, "English"), (LangMode::Ja, "日本語")],
                    &self.lang,
                    SettingsMessage::SetLang,
                ),
            ),
            setting_row(
                tr("화면 크기"),
                Some(tr("글자·여백을 모두 이 비율로 그립니다")),
                segmented(&[(80, "80%"), (90, "90%"), (100, "100%"), (110, "110%")], &self.scale, SettingsMessage::SetScale),
            ),
        ]);

        let mut startup_rows = vec![
            setting_row(
                tr("앱을 켤 때 서버 자동 시작"),
                Some(tr("꺼져 있는 Apache·DB 서버를 켭니다 (재부팅 뒤 사이트가 바로 열리게)")),
                switch(self.autostart).on_toggle(SettingsMessage::SetAutostart).into(),
            ),
            setting_row(
                tr("로그인할 때 LocalMan 실행"),
                Some(tr("위 옵션과 함께 켜 두면 컴퓨터를 켜자마자 서버가 준비됩니다")),
                switch(self.launch_at_login).on_toggle(SettingsMessage::SetLaunchAtLogin).into(),
            ),
        ];
        if let Some(e) = &self.startup_error {
            startup_rows.push(theme::log_block(vec![format!("✗ {e}")], SettingsMessage::CopyLog));
        }

        // 자동화 — MCP(Claude 등 AI)와 로컬 HTTP API
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| "LocalMan".into());
        let claude_cmd = format!("claude mcp add -s user localman -- \"{exe}\" --mcp");
        let desktop_json = format!(
            "{{\n  \"mcpServers\": {{\n    \"localman\": {{ \"command\": {}, \"args\": [\"--mcp\"] }}\n  }}\n}}",
            serde_json::to_string(&exe).unwrap_or_default()
        );
        let copy_btn = |label: &'static str, text: String, what: &'static str| {
            let shown = if self.copied == Some(what) { tr("복사했습니다") } else { label };
            btn(shown, Some(Icon::Copy), Kind::Flat).on_press(SettingsMessage::Copy(text, what))
        };
        let mut auto_rows = vec![
            setting_row(
                tr("MCP (Claude Code · Claude 데스크톱)"),
                Some(tr("AI가 사이트 목록·서버 켜고 끄기·DB 만들기·백업·서버에서 가져오기를 할 수 있습니다. DB·프로젝트 삭제와 서버로 올리기는 열지 않습니다.")),
                row![
                    copy_btn(tr("Claude Code 명령 복사"), claude_cmd, "mcp-cli"),
                    copy_btn(tr("데스크톱 설정 복사"), desktop_json, "mcp-desktop"),
                ]
                .spacing(6)
                .into(),
            ),
            setting_row(
                tr("로컬 HTTP API"),
                Some(tr("앱이 켜져 있는 동안 127.0.0.1에서만 듣고, 토큰이 있어야 합니다")),
                switch(self.api_on).on_toggle(SettingsMessage::SetApi).into(),
            ),
        ];
        if self.api_on {
            let base = format!("http://127.0.0.1:{}/api", crate::api::DEFAULT_PORT);
            let curl = format!(
                "curl -s -H \"Authorization: Bearer {}\" -X POST {base}/tools/list_projects",
                self.api_token
            );
            auto_rows.push(setting_row(
                tr("주소·토큰"),
                Some(tr("GET /api/tools 로 도구 목록, POST /api/tools/<이름> 에 JSON 인자")),
                row![
                    copy_btn(tr("주소 복사"), base, "api-url"),
                    copy_btn(tr("토큰 복사"), self.api_token.clone(), "api-token"),
                    copy_btn(tr("curl 예시 복사"), curl, "api-curl"),
                    btn(tr("새 토큰"), Some(Icon::Refresh), Kind::Ghost).on_press(SettingsMessage::NewApiToken),
                ]
                .spacing(6)
                .into(),
            ));
        }
        if let Some(e) = &self.api_error {
            auto_rows.push(theme::log_block(vec![format!("✗ {e}")], SettingsMessage::CopyLog));
        }

        let (status, tone) = if !self.https {
            (tr("꺼짐"), Tone::Neutral)
        } else if self.ca_trusted {
            (tr("인증기관 신뢰됨"), Tone::Success)
        } else {
            (tr("신뢰 안 됨 · 브라우저 경고"), Tone::Warning)
        };
        let toggle = if self.https_busy {
            Element::from(muted(tr("처리 중…")))
        } else {
            switch(self.https).on_toggle(SettingsMessage::SetHttps).into()
        };
        let mut https_rows = vec![
            setting_row(
                tr("모든 프로젝트를 HTTPS로도 열기"),
                Some(tr("로컬 인증기관으로 https://도메인 인증서를 만들고 만료 30일 전에 자동 갱신합니다")),
                toggle,
            ),
            setting_row(tr("상태"), None, chip(status, tone)),
        ];
        if self.https && !self.ca_trusted {
            https_rows.push(setting_row(
                tr("신뢰 등록 다시 시도"),
                Some(tr("끄고 다시 켜면 인증기관을 OS에 다시 등록합니다")),
                Space::with_width(0).into(),
            ));
        }
        if !self.https_log.is_empty() {
            https_rows.push(theme::log_block(self.https_log.clone(), SettingsMessage::CopyLog));
        }

        let info = group(vec![
            setting_row(tr("버전"), None, chip(concat!("v", env!("CARGO_PKG_VERSION")), Tone::Neutral)),
            setting_row(
                tr("데이터 폴더"),
                Some(tr("프로젝트 목록·DB 접속·인증서·이전 기록이 저장됩니다")),
                btn(tr("열기"), Some(Icon::FolderOpen), Kind::Flat).on_press(SettingsMessage::OpenDataDir).into(),
            ),
            setting_row(
                tr("만든 곳"),
                None,
                btn(tr("이온디 · eond.com"), Some(Icon::Globe), Kind::Ghost).on_press(SettingsMessage::OpenSite).into(),
            ),
        ]);

        // 후원 — 카카오페이는 영어 화면을 쓰는 한국 사용자도 있어 언어와 상관없이 항상 보인다
        let mut donate_rows = vec![setting_row(
            tr("앱이 도움이 됐다면"),
            Some(tr("광고 없이 무료로 유지하는 데 쓰입니다")),
            row![
                btn(tr("카카오페이"), Some(Icon::QrCode), Kind::Flat).on_press(SettingsMessage::ToggleKakaoQr),
                btn(tr("PayPal로 후원"), Some(Icon::Heart), Kind::Primary).on_press(SettingsMessage::OpenPayPal),
            ]
            .spacing(6)
            .into(),
        )];
        if self.show_kakao_qr {
            let mut side = column![
                theme::title(tr("카카오페이로 후원")),
                theme::muted(tr("휴대폰 카메라나 카카오톡으로 찍어 주세요")),
                Space::with_height(8),
                row![
                    btn(tr("링크 열기"), Some(Icon::ExternalLink), Kind::Flat).on_press(SettingsMessage::OpenKakaoPay),
                    btn(tr("링크 복사"), Some(Icon::Copy), Kind::Flat).on_press(SettingsMessage::CopyKakaoPay),
                ]
                .spacing(6),
            ]
            .spacing(4);
            if self.kakao_copied {
                side = side.push(theme::status(tr("복사했습니다 — 카카오톡으로 보내세요"), Tone::Success));
            }
            donate_rows.push(
                iced::widget::row![theme::qr_code(KAKAOPAY_URL, 4.0), side]
                    .spacing(20)
                    .align_y(iced::Alignment::Center)
                    .into(),
            );
        }

        column![
            theme::page_header(tr("설정"), tr("화면, 시작, 자동화, HTTPS, 앱 정보"), None),
            Space::with_height(16),
            section_label(tr("화면")),
            screen,
            Space::with_height(14),
            section_label(tr("시작")),
            group(startup_rows),
            Space::with_height(14),
            section_label(tr("자동화 (MCP·API)")),
            group(auto_rows),
            Space::with_height(14),
            section_label("HTTPS"),
            group(https_rows),
            Space::with_height(14),
            section_label(tr("정보")),
            info,
            Space::with_height(14),
            section_label(tr("후원")),
            group(donate_rows),
        ]
        .into()
    }
}

/// 사이드바 아래 요약에 쓰는 한 줄
pub fn https_summary(on: bool) -> (&'static str, Tone) {
    if on { (tr("HTTPS 켜짐"), Tone::Primary) } else { (tr("HTTPS 꺼짐"), Tone::Neutral) }
}

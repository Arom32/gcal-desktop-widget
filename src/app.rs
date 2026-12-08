use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Layout, Painter, Pos2, Rect, RichText, Sense,
    Stroke, UiBuilder, Vec2, ViewportCommand, pos2, text::LayoutJob, text::TextWrapping,
};
use serde::{Deserialize, Serialize};

use crate::desktop::{self, Hwnd};
use crate::ics::{self, Calendar, Occurrence};

const WEEKDAYS: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];
const ACCENT: Color32 = Color32::from_rgb(66, 133, 244);
const MUTED: Color32 = Color32::from_rgb(150, 156, 168);
const TEXT: Color32 = Color32::from_rgb(232, 234, 240);
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "GCalWidget";
/// 갱신 주기 선택지(분). 0은 수동.
const REFRESH_CHOICES: [(u32, &str); 7] = [
    (15, "15분"),
    (30, "30분"),
    (60, "1시간"),
    (180, "3시간"),
    (360, "6시간"),
    (720, "12시간"),
    (0, "수동(↻ 버튼만)"),
];

/// 구글 캘린더 기본 색(공작새, 토마토, 세이지, 바나나, 포도, 귤, 플라밍고, 블루베리, 바질, 흑연, 라벤더).
const PALETTE: [[u8; 3]; 11] = [
    [3, 155, 229],
    [213, 0, 0],
    [51, 182, 121],
    [246, 191, 38],
    [142, 36, 170],
    [244, 81, 30],
    [230, 124, 115],
    [63, 81, 181],
    [11, 128, 67],
    [97, 97, 97],
    [121, 134, 203],
];

/// 캘린더 하나: iCal 주소와 표시 색.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct CalSource {
    url: String,
    color: [u8; 3],
}

/// 설정 화면에서 바꾸고 디스크에 저장하는 값.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Settings {
    calendars: Vec<CalSource>,
    /// 이전 버전 호환용(줄마다 주소 하나). 읽기만 하고 calendars로 옮긴다.
    #[serde(skip_serializing)]
    urls: String,
    opacity: f32,
    refresh_minutes: u32,
    /// 달력 : 일정 목록 너비 비율 (예: 4.5 → 4.5:1)
    split: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { calendars: Vec::new(), urls: String::new(), opacity: 0.85, refresh_minutes: 60, split: 4.5 }
    }
}

impl Settings {
    /// 이전 형식(urls 문자열)을 캘린더 목록으로 옮긴다.
    fn migrate(&mut self) {
        if self.calendars.is_empty() && !self.urls.trim().is_empty() {
            let text = std::mem::take(&mut self.urls);
            add_calendars(&mut self.calendars, &text);
        }
        self.urls.clear();
    }

    fn url_list(&self) -> Vec<String> {
        self.calendars.iter().map(|c| normalize_url(&c.url)).collect()
    }
}

/// 붙여넣은 주소를 요청 가능한 형태로 정리한다.
/// 보이지 않는 문자·따옴표·공백을 지우고, iframe 코드를 붙여넣었으면 src만 뽑고,
/// URI에 쓸 수 없는 문자(한글 등)는 퍼센트 인코딩한다.
fn normalize_url(u: &str) -> String {
    let mut s = u.trim();
    // `<iframe src="https://...">` 같은 코드를 통째로 붙여넣은 경우 주소 부분만 쓴다.
    if let Some(i) = s.find("https://").or_else(|| s.find("http://")).or_else(|| s.find("webcal://")) {
        s = &s[i..];
        if let Some(end) = s.find(|c: char| matches!(c, '"' | '\'' | '<' | '>')) {
            s = &s[..end];
        }
    }
    let s = match s.strip_prefix("webcal://") {
        Some(rest) => format!("https://{rest}"),
        None => s.to_string(),
    };
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() || c.is_control() || matches!(c, '\u{200B}'..='\u{200D}' | '\u{FEFF}' | '\u{2060}') {
            continue;
        }
        if c.is_ascii() && !matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}') {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

/// 여러 줄 텍스트의 주소들을 목록에 추가한다(중복은 건너뛰고, 아직 안 쓴 색을 배정).
/// 추가한 개수를 돌려준다.
fn add_calendars(list: &mut Vec<CalSource>, text: &str) -> usize {
    let mut added = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let url = normalize_url(line);
        if list.iter().any(|c| normalize_url(&c.url) == url) {
            continue;
        }
        let color = PALETTE
            .iter()
            .find(|p| !list.iter().any(|c| c.color == **p))
            .copied()
            .unwrap_or(PALETTE[list.len() % PALETTE.len()]);
        list.push(CalSource { url, color });
        added += 1;
    }
    added
}

/// 주소에는 비밀 토큰이 들어 있으므로 화면에는 앞뒤만 보여 준다.
fn short_url(u: &str) -> String {
    let host = u.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(u);
    let tail: String = u.chars().rev().take(10).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{host}/…{tail}")
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// 배경색 위에 읽기 좋은 글자색(밝은 색이면 검정).
fn text_on(c: Color32) -> Color32 {
    let l = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if l > 165.0 { Color32::from_rgb(30, 30, 30) } else { Color32::WHITE }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    /// 평소: 위치·크기 고정, 클릭만 받음
    Normal,
    Settings,
    /// 위치 이동·크기 조절
    Edit,
}

/// 백그라운드 다운로드 스레드와 화면이 함께 쓰는 상태.
#[derive(Default)]
struct Shared {
    /// 주소(정규화) → 받아 온 캘린더
    calendars: HashMap<String, Calendar>,
    generation: u64,
    loading: bool,
    error: Option<String>,
    updated: Option<DateTime<Local>>,
}

pub struct WidgetApp {
    hwnd: Option<Hwnd>,
    first_frame: bool,
    env_override: bool,
    stored_calendars: Vec<CalSource>,
    settings: Settings,
    draft: Settings,
    autostart: bool,
    paste_note: Option<String>,
    new_url: String,
    mode: Mode,
    shared: Arc<Mutex<Shared>>,
    last_fetch: Option<Instant>,
    last_trim: Instant,
    month: NaiveDate,
    selected: NaiveDate,
    cache_key: Option<(NaiveDate, NaiveDate, u64)>,
    occurrences: Vec<Occurrence>,
    /// 날짜 → occurrences 인덱스
    by_day: HashMap<NaiveDate, Vec<usize>>,
}

impl WidgetApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::Theme::Dark);

        let mut settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, "settings"))
            .unwrap_or_else(|| {
                // 이전 버전에서 저장한 값 가져오기
                let mut s = Settings::default();
                if let Some(st) = cc.storage {
                    s.urls = st.get_string("ics_urls").unwrap_or_default();
                    if let Some(o) = st.get_string("opacity").and_then(|v| v.parse().ok()) {
                        s.opacity = o;
                    }
                }
                s
            });
        settings.migrate();
        let stored_calendars = settings.calendars.clone();
        // 개발·시험용: GCAL_WIDGET_URL 환경 변수가 있으면 그 주소를 쓰고 저장하지 않는다.
        let env_override = std::env::var("GCAL_WIDGET_URL").ok();
        if let Some(u) = &env_override {
            settings.calendars.clear();
            add_calendars(&mut settings.calendars, u);
        }

        // 지난번에 받아 둔 일정으로 바로 그린 뒤, 곧이어 새로 받아온다.
        let _ = std::fs::remove_file(data_dir().join("cache.ics")); // 이전 버전의 합친 캐시
        let mut shared = Shared::default();
        for url in settings.url_list() {
            if let Ok(text) = std::fs::read_to_string(cache_path(&url)) {
                shared.calendars.insert(url, ics::parse(&text));
            }
        }
        shared.generation = 1;

        // 시험용: GCAL_WIDGET_SELECT=2026-12-25 로 처음 선택할 날짜 지정
        let today = std::env::var("GCAL_WIDGET_SELECT")
            .ok()
            .and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
            .unwrap_or_else(|| Local::now().date_naive());
        Self {
            hwnd: Hwnd::from_creation_context(cc),
            first_frame: true,
            env_override: env_override.is_some(),
            stored_calendars,
            // 시험용: GCAL_WIDGET_MODE=settings|edit 로 특정 화면에서 시작
            mode: match std::env::var("GCAL_WIDGET_MODE").as_deref() {
                Ok("settings") => Mode::Settings,
                Ok("edit") => Mode::Edit,
                _ if settings.calendars.is_empty() => Mode::Settings,
                _ => Mode::Normal,
            },
            draft: settings.clone(),
            settings,
            autostart: autostart_enabled(),
            paste_note: None,
            new_url: String::new(),
            shared: Arc::new(Mutex::new(shared)),
            last_fetch: None,
            last_trim: Instant::now(),
            month: first_of_month(today),
            selected: today,
            cache_key: None,
            occurrences: Vec::new(),
            by_day: HashMap::new(),
        }
    }

    fn set_mode(&mut self, ctx: &egui::Context, mode: Mode) {
        self.mode = mode;
        ctx.send_viewport_cmd(ViewportCommand::Resizable(mode == Mode::Edit));
        if let Some(h) = self.hwnd {
            h.set_keyboard(mode != Mode::Normal);
        }
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        let urls = self.settings.url_list();
        self.last_fetch = Some(Instant::now());
        if urls.is_empty() {
            return;
        }
        {
            let mut s = self.shared.lock().unwrap();
            if s.loading {
                return;
            }
            s.loading = true;
        }
        let shared = Arc::clone(&self.shared);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // 캘린더마다 따로 받고, 파싱도 화면 스레드 밖에서 끝낸다.
            // 하나가 실패해도 나머지는 갱신하고, 실패한 캘린더는 이전 데이터를 유지한다.
            let results: Vec<(String, Result<Calendar, String>)> = urls
                .into_iter()
                .map(|u| {
                    let r = fetch_ics(&u).map(|text| {
                        let _ = save_cache(&u, &text);
                        ics::parse(&text)
                    });
                    (u, r)
                })
                .collect();
            let mut s = shared.lock().unwrap();
            s.loading = false;
            let mut errors = Vec::new();
            let mut any_ok = false;
            for (u, r) in results {
                match r {
                    Ok(cal) => {
                        s.calendars.insert(u, cal);
                        any_ok = true;
                    }
                    Err(e) => errors.push(e),
                }
            }
            if any_ok {
                s.generation += 1;
                s.updated = Some(Local::now());
            }
            s.error = (!errors.is_empty()).then(|| errors.join(" / "));
            drop(s);
            ctx.request_repaint();
        });
    }

    fn refresh_due(&self) -> bool {
        match (self.last_fetch, self.settings.refresh_minutes) {
            (None, _) => true,
            (Some(_), 0) => false,
            (Some(t), m) => t.elapsed() >= StdDuration::from_secs(u64::from(m) * 60),
        }
    }

    fn grid_start(&self) -> NaiveDate {
        self.month - Duration::days(self.month.weekday().num_days_from_sunday() as i64)
    }

    /// 보고 있는 달·선택한 날짜가 바뀌었거나 새 데이터가 오면 반복 일정을 다시 펼친다.
    fn refresh_occurrences(&mut self) {
        let grid = self.grid_start();
        let from = grid.min(self.selected);
        let to = (grid + Duration::days(42))
            .max(self.selected + Duration::days(1));
        let s = self.shared.lock().unwrap();
        let key = (from, to, s.generation);
        if self.cache_key == Some(key) {
            return;
        }
        let (from_t, to_t) = (local_midnight(from), local_midnight(to));
        let mut occ = Vec::new();
        for (i, url) in self.settings.url_list().iter().enumerate() {
            if let Some(cal) = s.calendars.get(url) {
                occ.extend(cal.expand(from_t, to_t).into_iter().map(|mut o| {
                    o.source = i;
                    o
                }));
            }
        }
        drop(s);
        occ.sort_by_key(|o| (o.start, !o.all_day));
        self.occurrences = occ;

        self.by_day.clear();
        for (i, o) in self.occurrences.iter().enumerate() {
            let first = o.start.date_naive();
            let last = if o.end > o.start {
                (o.end - Duration::seconds(1)).date_naive()
            } else {
                first
            };
            let mut d = first.max(from);
            while d <= last && d < to {
                self.by_day.entry(d).or_default().push(i);
                d += Duration::days(1);
            }
        }
        self.cache_key = Some(key);
    }

    fn color_of(&self, o: &Occurrence) -> Color32 {
        self.settings.calendars.get(o.source).map_or(ACCENT, |c| rgb(c.color))
    }

    fn day_events(&self, day: NaiveDate) -> impl Iterator<Item = &Occurrence> {
        self.by_day
            .get(&day)
            .into_iter()
            .flatten()
            .map(|&i| &self.occurrences[i])
    }

    // ───────────────────────── 왼쪽: 월간 달력 ─────────────────────────

    fn month_view(&mut self, ui: &mut egui::Ui) {
        let today = Local::now().date_naive();
        let now = Local::now();

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{}월", self.month.month()))
                    .size(30.0)
                    .strong()
                    .color(Color32::WHITE),
            );
            ui.add_space(2.0);
            ui.label(RichText::new(self.month.year().to_string()).size(16.0).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("오늘").clicked() {
                    self.month = first_of_month(today);
                    self.selected = today;
                }
                if ui.button("⏵").on_hover_text("다음 달").clicked() {
                    self.month = add_months(self.month, 1);
                }
                if ui.button("⏴").on_hover_text("이전 달").clicked() {
                    self.month = add_months(self.month, -1);
                }
            });
        });
        ui.add_space(4.0);

        let area = ui.available_rect_before_wrap();
        let head_h = 22.0;
        let cell_w = area.width() / 7.0;
        let grid_start = self.grid_start();
        let first_wd = self.month.weekday().num_days_from_sunday() as i64;
        let weeks = (first_wd + days_in_month(self.month) + 6) / 7;
        let cell_h = (area.height() - head_h) / weeks as f32;
        let painter = ui.painter_at(area);

        for (i, w) in WEEKDAYS.iter().enumerate() {
            painter.text(
                pos2(area.left() + cell_w * (i as f32 + 0.5), area.top() + head_h * 0.5),
                Align2::CENTER_CENTER,
                *w,
                FontId::proportional(12.0),
                weekday_color(i).gamma_multiply(0.75),
            );
        }

        let line = Stroke::new(1.0, Color32::from_white_alpha(14));
        for w in 0..weeks {
            for i in 0..7 {
                let date = grid_start + Duration::days(w * 7 + i);
                let rect = Rect::from_min_size(
                    pos2(area.left() + cell_w * i as f32, area.top() + head_h + cell_h * w as f32),
                    Vec2::new(cell_w, cell_h),
                );
                let resp = ui.interact(rect, ui.scope_id().with(("cell", date)), Sense::click());
                self.paint_cell(&painter, rect, date, today, now, resp.hovered(), line);
                if resp.clicked() {
                    self.selected = date;
                    if date.month() != self.month.month() {
                        self.month = first_of_month(date);
                    }
                }
                if self.by_day.contains_key(&date) {
                    resp.on_hover_ui(|ui| {
                        ui.label(RichText::new(day_label(date, today)).strong());
                        for o in self.day_events(date) {
                            ui.label(format!("{}  {}", time_text(o, date), o.summary));
                        }
                    });
                }
            }
        }
        ui.allocate_rect(area, Sense::hover());
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_cell(
        &self,
        p: &Painter,
        rect: Rect,
        date: NaiveDate,
        today: NaiveDate,
        now: DateTime<Local>,
        hovered: bool,
        line: Stroke,
    ) {
        let in_month = date.month() == self.month.month();
        let inner = rect.shrink(1.5);
        if date == self.selected {
            p.rect_filled(inner, 6.0, ACCENT.gamma_multiply(0.14));
            p.rect_stroke(inner, 6.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.7)), egui::StrokeKind::Inside);
        } else if hovered {
            p.rect_filled(inner, 6.0, Color32::from_white_alpha(10));
        }
        // 가는 구분선(위쪽)
        p.line_segment([rect.left_top(), rect.right_top()], line);

        // 날짜 숫자
        let num_pos = pos2(rect.left() + 8.0, rect.top() + 5.0);
        let wd = date.weekday().num_days_from_sunday() as usize;
        let mut col = weekday_color(wd);
        if !in_month {
            col = col.gamma_multiply(0.3);
        }
        let num = date.day().to_string();
        if date == today {
            let c = num_pos + Vec2::new(if num.len() > 1 { 8.0 } else { 4.0 }, 9.0);
            p.circle_filled(c, 11.5, ACCENT);
            col = Color32::WHITE;
            p.text(c, Align2::CENTER_CENTER, &num, FontId::proportional(14.0), col);
        } else {
            p.text(num_pos, Align2::LEFT_TOP, &num, FontId::proportional(14.0), col);
        }

        // 일정 제목들
        let events: Vec<&Occurrence> = self.day_events(date).collect();
        if events.is_empty() {
            return;
        }
        let row_h = 17.0;
        let top = rect.top() + 26.0;
        let room = ((rect.bottom() - 3.0 - top) / row_h).floor().max(0.0) as usize;
        let shown = if events.len() > room { room.saturating_sub(1) } else { events.len() };
        let x0 = rect.left() + 5.0;
        let w = rect.width() - 10.0;
        let fade = if in_month { 1.0 } else { 0.45 };
        for (k, o) in events.iter().take(shown).enumerate() {
            let y = top + row_h * k as f32;
            // 시간 일정도 종일 일정과 같은 칩으로 그린다(시간은 오른쪽 상세에서 강조).
            // 이미 끝난 일정만 흐리게.
            let past = o.end <= now && !o.all_day;
            let color = self.color_of(o);
            let alpha = fade * if past { 0.45 } else { 0.85 };
            let chip = Rect::from_min_size(pos2(x0, y), Vec2::new(w, row_h - 2.0));
            p.rect_filled(chip, 3.0, color.gamma_multiply(alpha));
            let txt = text_on(color).gamma_multiply(if past { 0.6 * fade } else { fade });
            text_trunc(p, pos2(x0 + 4.0, y + 1.0), &o.summary, 11.5, txt, w - 6.0);
        }
        if events.len() > shown {
            let y = top + row_h * shown as f32;
            text_trunc(
                p,
                pos2(x0 + 2.0, y + 1.0),
                &format!("+{}개 더", events.len() - shown),
                11.0,
                MUTED.gamma_multiply(fade),
                w,
            );
        }
    }

    // ───────────────────────── 오른쪽: 일정 목록 ─────────────────────────

    fn side_view(&mut self, ui: &mut egui::Ui) {
        let today = Local::now().date_naive();
        let day = self.selected;
        let wd_col = weekday_color(day.weekday().num_days_from_sunday() as usize);
        // 1줄: 큰 날짜 숫자 + 버튼, 2줄: 월·요일·오늘 (좁은 칸에서도 겹치지 않게)
        ui.horizontal(|ui| {
            ui.label(RichText::new(day.day().to_string()).size(30.0).strong().color(wd_col));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ui.small_button("⚙").on_hover_text("설정").clicked() {
                    self.draft = self.settings.clone();
                    let ctx = ui.ctx().clone();
                    self.set_mode(&ctx, Mode::Settings);
                }
                if ui.small_button("↻").on_hover_text("지금 새로고침").clicked() {
                    let ctx = ui.ctx().clone();
                    self.fetch(&ctx);
                }
            });
        });
        let rel = match (day - today).num_days() {
            0 => " · 오늘",
            1 => " · 내일",
            -1 => " · 어제",
            _ => "",
        };
        ui.add(
            egui::Label::new(
                RichText::new(format!("{}년 {}월 {}요일{rel}", day.year(), day.month(), weekday_name(day)))
                    .size(12.0)
                    .color(if rel.is_empty() { MUTED } else { TEXT }),
            )
            .truncate(),
        );
        ui.separator();
        self.agenda(ui);
    }

    /// 달력에서 클릭한 날짜의 일정만, 상세 내용까지 펼쳐서 보여 준다.
    fn agenda(&self, ui: &mut egui::Ui) {
        let now = Local::now();
        let day = self.selected;
        let max_h = (ui.available_height() - 20.0).max(40.0);
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                let mut any = false;
                for o in self.day_events(day) {
                    any = true;
                    event_card(ui, o, day, now, self.color_of(o));
                    ui.add_space(4.0);
                }
                if !any {
                    ui.add_space(4.0);
                    ui.label(RichText::new("일정이 없습니다").color(MUTED));
                }
            });
        self.footer(ui);
    }

    fn footer(&self, ui: &mut egui::Ui) {
        let s = self.shared.lock().unwrap();
        let (text, col) = if s.loading {
            ("불러오는 중…".to_string(), MUTED)
        } else if let Some(e) = &s.error {
            (e.clone(), Color32::from_rgb(240, 120, 110))
        } else if let Some(t) = s.updated {
            (format!("{} 업데이트", t.format("%H:%M")), MUTED)
        } else if self.settings.calendars.is_empty() {
            ("⚙ 에서 iCal 주소를 설정하세요".to_string(), MUTED)
        } else {
            ("저장된 일정 표시 중".to_string(), MUTED)
        };
        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(col)).truncate())
            .on_hover_text(match &s.error {
                Some(e) => e.clone(),
                None => String::new(),
            });
    }

    // ───────────────────────── 설정 ─────────────────────────

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let width = ui.available_width().min(440.0);
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.label(RichText::new("설정").size(20.0).strong().color(Color32::WHITE));
                ui.add_space(8.0);

                ui.label(RichText::new("캘린더").strong());
                ui.label(
                    RichText::new(
                        "구글 캘린더(웹) → 설정 → 왼쪽에서 캘린더 선택 → '캘린더 통합' → \
                         'iCal 형식의 비공개 주소'를 복사해 추가하세요. 색 네모를 누르면 색을 바꿀 수 있습니다.",
                    )
                    .size(11.5)
                    .color(MUTED),
                );
                ui.add_space(4.0);

                // 캘린더 목록: [색] 이름  주소(일부)  [✕]
                let names: Vec<Option<String>> = {
                    let s = self.shared.lock().unwrap();
                    self.draft
                        .calendars
                        .iter()
                        .map(|c| s.calendars.get(&normalize_url(&c.url)).and_then(|cal| cal.name.clone()))
                        .collect()
                };
                let mut remove = None;
                for (i, c) in self.draft.calendars.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        egui::color_picker::color_edit_button_srgb(ui, &mut c.color);
                        let name = names[i].clone().unwrap_or_else(|| format!("캘린더 {} (저장하면 불러옴)", i + 1));
                        ui.label(RichText::new(name).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("✕").on_hover_text("이 캘린더 빼기").clicked() {
                                remove = Some(i);
                            }
                            ui.label(RichText::new(short_url(&c.url)).size(11.0).color(MUTED));
                        });
                    });
                }
                if let Some(i) = remove {
                    self.draft.calendars.remove(i);
                }
                if self.draft.calendars.is_empty() {
                    ui.label(RichText::new("아직 추가한 캘린더가 없습니다").size(11.5).color(MUTED));
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    // 키보드 포커스가 없어도 동작하도록 클립보드를 직접 읽는다.
                    if ui.button("📋 붙여넣기로 추가").on_hover_text("복사해 둔 iCal 주소를 바로 추가").clicked() {
                        self.paste_note = match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                            Ok(text) => match add_calendars(&mut self.draft.calendars, &text) {
                                0 => Some("추가할 새 주소가 없습니다".into()),
                                _ => None,
                            },
                            Err(_) => Some("클립보드에 글자가 없습니다".into()),
                        };
                    }
                    let add_w = 44.0;
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.new_url)
                            .hint_text("또는 주소 입력 (Ctrl+V)")
                            .desired_width(ui.available_width() - add_w - 8.0),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.add_sized([add_w, 20.0], egui::Button::new("추가")).clicked() || enter {
                        let text = std::mem::take(&mut self.new_url);
                        self.paste_note = (add_calendars(&mut self.draft.calendars, &text) == 0)
                            .then(|| "추가할 새 주소가 없습니다".into());
                    }
                });
                if let Some(note) = &self.paste_note {
                    ui.label(RichText::new(note).size(11.0).color(MUTED));
                }
                ui.label(
                    RichText::new("이 주소를 아는 사람은 누구나 일정을 볼 수 있으니 공유하지 마세요.")
                        .size(11.0)
                        .color(Color32::from_rgb(230, 180, 90)),
                );
                ui.add_space(10.0);

                egui::Grid::new("settings_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("자동 갱신");
                    let current = REFRESH_CHOICES
                        .iter()
                        .find(|(m, _)| *m == self.draft.refresh_minutes)
                        .map_or("사용자 지정", |(_, l)| l);
                    egui::ComboBox::from_id_salt("refresh")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for (m, label) in REFRESH_CHOICES {
                                ui.selectable_value(&mut self.draft.refresh_minutes, m, label);
                            }
                        });
                    ui.end_row();

                    ui.label("달력 : 일정 목록");
                    ui.add(
                        egui::Slider::new(&mut self.draft.split, 1.5..=8.0)
                            .step_by(0.5)
                            .custom_formatter(|v, _| format!("{v:.1} : 1")),
                    );
                    ui.end_row();

                    ui.label("배경 불투명도");
                    ui.add(egui::Slider::new(&mut self.draft.opacity, 0.2..=1.0));
                    ui.end_row();

                    ui.label("시작 프로그램");
                    if ui.checkbox(&mut self.autostart, "Windows 시작 시 자동 실행").changed() {
                        set_autostart(self.autostart);
                        self.autostart = autostart_enabled();
                    }
                    ui.end_row();
                });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("저장").clicked() {
                        let old = self.settings.url_list();
                        self.settings = self.draft.clone();
                        let new = self.settings.url_list();
                        if !self.env_override {
                            self.stored_calendars = self.settings.calendars.clone();
                        }
                        if old != new {
                            // 뺀 캘린더의 데이터·캐시는 지우고, 새 목록으로 다시 받는다.
                            let mut s = self.shared.lock().unwrap();
                            s.calendars.retain(|u, _| new.contains(u));
                            s.generation += 1;
                            s.error = None;
                            drop(s);
                            for u in old.iter().filter(|u| !new.contains(u)) {
                                let _ = std::fs::remove_file(cache_path(u));
                            }
                            if new.iter().any(|u| !old.contains(u)) {
                                self.last_fetch = None; // 새 캘린더는 바로 받기
                            }
                        }
                        self.paste_note = None;
                        self.cache_key = None;
                        self.set_mode(&ctx, Mode::Normal);
                    }
                    if ui.button("취소").clicked() {
                        self.draft = self.settings.clone();
                        self.paste_note = None;
                        self.new_url.clear();
                        self.set_mode(&ctx, Mode::Normal);
                    }
                    ui.separator();
                    if ui.button("위치·크기 조절").clicked() {
                        self.set_mode(&ctx, Mode::Edit);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("위젯 종료").clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                });
            });
        });
    }

    // ───────────────────────── 편집 모드(이동·크기) ─────────────────────────

    fn edit_overlay(&mut self, ui: &mut egui::Ui, panel: Rect) {
        let ctx = ui.ctx().clone();
        let p = ui.painter();
        p.rect_filled(panel, 14.0, Color32::from_black_alpha(110));
        p.rect_stroke(panel.shrink(1.0), 14.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);

        // 전체를 끌면 창 이동
        let drag = ui.interact(panel, ui.scope_id().with("edit_drag"), Sense::drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.hovered() {
            ctx.set_cursor_icon(CursorIcon::Move);
        }

        // 오른쪽 아래 모서리를 끌면 크기 조절
        let grip = Rect::from_min_max(panel.right_bottom() - Vec2::splat(26.0), panel.right_bottom());
        let g = ui.interact(grip, ui.scope_id().with("edit_grip"), Sense::drag());
        for k in 0..3 {
            let o = 6.0 + k as f32 * 5.0;
            p.line_segment(
                [grip.right_bottom() - Vec2::new(o, 5.0), grip.right_bottom() - Vec2::new(5.0, o)],
                Stroke::new(1.5, Color32::WHITE),
            );
        }
        if g.hovered() {
            ctx.set_cursor_icon(CursorIcon::ResizeSouthEast);
        }
        if g.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
        }

        let c = panel.center();
        p.text(
            c - Vec2::new(0.0, 22.0),
            Align2::CENTER_CENTER,
            "끌어서 옮기기 · 오른쪽 아래 모서리로 크기 조절",
            FontId::proportional(15.0),
            Color32::WHITE,
        );
        let btn = Rect::from_center_size(c + Vec2::new(0.0, 14.0), Vec2::new(110.0, 30.0));
        if ui.put(btn, egui::Button::new(RichText::new("완료 (고정)").strong())).clicked() {
            self.set_mode(&ctx, Mode::Normal);
        }
    }
}

impl eframe::App for WidgetApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            self.first_frame = false;
            if let Some(h) = self.hwnd {
                h.pin_to_desktop();
                h.set_keyboard(self.mode != Mode::Normal);
            }
        }

        if self.refresh_due() {
            self.fetch(&ctx);
        }
        self.refresh_occurrences();

        let frame = egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(24, 26, 32, (self.settings.opacity * 255.0) as u8))
            .corner_radius(14)
            .inner_margin(16)
            .stroke(Stroke::new(1.0, Color32::from_white_alpha(20)));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            if self.mode == Mode::Settings {
                self.settings_view(ui);
                return;
            }
            let gap = 18.0;
            let s = self.settings.split;
            let left_w = (full.width() - gap) * s / (s + 1.0);
            let left = Rect::from_min_size(full.min, Vec2::new(left_w, full.height()));
            let right = Rect::from_min_max(pos2(left.right() + gap, full.top()), full.max);
            ui.painter().line_segment(
                [pos2(left.right() + gap * 0.5, full.top()), pos2(left.right() + gap * 0.5, full.bottom())],
                Stroke::new(1.0, Color32::from_white_alpha(18)),
            );
            ui.scope_builder(UiBuilder::new().max_rect(left), |ui| self.month_view(ui));
            ui.scope_builder(UiBuilder::new().max_rect(right), |ui| self.side_view(ui));
            if self.mode == Mode::Edit {
                let panel = full.expand(16.0);
                self.edit_overlay(ui, panel);
            }
        });

        // 맨 아래 유지 + 쉬는 동안 메모리 반납 + 다음 '분'이 바뀔 때 다시 그리기
        let now = Local::now();
        let to_next_minute = 60.5 - f64::from(now.second());
        ctx.request_repaint_after(StdDuration::from_secs_f64(to_next_minute));
        let idle = self.mode == Mode::Normal && !ctx.input(|i| i.pointer.has_pointer()) && ctx.dragged_id().is_none();
        if idle && self.last_trim.elapsed() >= StdDuration::from_secs(20) {
            self.last_trim = Instant::now();
            if let Some(h) = self.hwnd {
                h.send_to_bottom();
            }
            // 실험용: GCAL_EXP_NO_TRIM이 있으면 메모리 반납을 하지 않는다.
            if std::env::var_os("GCAL_EXP_NO_TRIM").is_none() {
                desktop::trim_memory();
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4] // 창 자체는 투명, 둥근 패널만 보이게
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let mut to_save = self.settings.clone();
        if self.env_override {
            to_save.calendars = self.stored_calendars.clone();
        }
        eframe::set_value(storage, "settings", &to_save);
    }
}

/// 일정 카드: 캘린더 색 막대 + 시간·제목, 그 아래 장소·설명·링크까지 항상 펼쳐서 보여 준다.
fn event_card(ui: &mut egui::Ui, o: &Occurrence, day: NaiveDate, now: DateTime<Local>, color: Color32) {
    let past = o.end <= now && !(o.all_day && o.start.date_naive() == now.date_naive());
    let text_col = if past { MUTED.gamma_multiply(0.8) } else { TEXT };
    let bar_col = if past { color.gamma_multiply(0.45) } else { color };

    let frame = egui::Frame::new()
        .fill(Color32::from_white_alpha(8))
        .corner_radius(6)
        .inner_margin(egui::Margin { left: 12, right: 6, top: 5, bottom: 6 });
    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        // 시간을 맨 위에 크게, 캘린더 색으로 강조
        let time_col = if past { MUTED } else { color.lerp_to_gamma(Color32::WHITE, 0.25) };
        let time = if o.all_day {
            if (o.end - o.start) > Duration::days(1) { range_text(o) } else { "종일".into() }
        } else {
            range_text(o)
        };
        ui.add(egui::Label::new(RichText::new(time).size(16.0).strong().color(time_col)).wrap());
        if !o.all_day {
            if let Some(len) = duration_text(o) {
                ui.label(RichText::new(len).size(11.0).color(MUTED));
            }
        }
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(&o.summary).size(13.0).strong().color(text_col)).wrap());
        let small = |t: String| RichText::new(t).size(11.5).color(MUTED);
        if !o.location.is_empty() {
            ui.add(egui::Label::new(small(format!("📍 {}", o.location))).wrap());
        }
        if !o.description.is_empty() {
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(&o.description).size(12.0).color(text_col)).wrap());
        }
        ui.add_space(2.0);
        ui.hyperlink_to(
            RichText::new("구글 캘린더에서 열기 ↗").size(11.0),
            format!(
                "https://calendar.google.com/calendar/r/day/{}/{}/{}",
                day.year(),
                day.month(),
                day.day()
            ),
        );
    });
    // 왼쪽 가장자리에 캘린더 색 막대
    let r = resp.response.rect;
    let bar = Rect::from_min_max(pos2(r.left() + 3.0, r.top() + 5.0), pos2(r.left() + 6.0, r.bottom() - 5.0));
    ui.painter().rect_filled(bar, 1.5, bar_col);
}

/// 시간 일정의 길이 ("1시간 30분").
fn duration_text(o: &Occurrence) -> Option<String> {
    let m = (o.end - o.start).num_minutes();
    if m <= 0 {
        return None;
    }
    let (h, m) = (m / 60, m % 60);
    Some(match (h, m) {
        (0, m) => format!("{m}분"),
        (h, 0) => format!("{h}시간"),
        (h, m) => format!("{h}시간 {m}분"),
    })
}

/// 펼친 카드에 보여 줄 시간 범위.
fn range_text(o: &Occurrence) -> String {
    if o.all_day {
        let last = (o.end - Duration::days(1)).date_naive();
        let first = o.start.date_naive();
        if last > first {
            format!("{} ~ {} (종일)", first.format("%m/%d"), last.format("%m/%d"))
        } else {
            "종일".into()
        }
    } else if o.end <= o.start {
        o.start.format("%H:%M").to_string()
    } else if o.end.time() == chrono::NaiveTime::MIN
        && o.end.date_naive() == o.start.date_naive() + Duration::days(1)
    {
        // 다음 날 자정에 끝나면 '~ 24:00'으로 (12/20 00:00보다 읽기 쉬움)
        format!("{} ~ 24:00", o.start.format("%H:%M"))
    } else if o.start.date_naive() == o.end.date_naive() {
        format!("{} ~ {}", o.start.format("%H:%M"), o.end.format("%H:%M"))
    } else {
        format!("{} ~ {}", o.start.format("%m/%d %H:%M"), o.end.format("%m/%d %H:%M"))
    }
}

fn time_text(o: &Occurrence, day: NaiveDate) -> String {
    if o.all_day {
        "종일".into()
    } else if o.start.date_naive() == day {
        o.start.format("%H:%M").to_string()
    } else {
        "계속".into()
    }
}

/// 한 줄로, 넘치면 …으로 자른 글자를 그린다.
fn text_trunc(p: &Painter, pos: Pos2, text: &str, size: f32, color: Color32, max_w: f32) {
    if max_w <= 4.0 {
        return;
    }
    let mut job = LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
    job.wrap = TextWrapping::truncate_at_width(max_w);
    let galley = p.layout_job(job);
    p.galley(pos, galley, color);
}

fn fetch_ics(url: &str) -> Result<String, String> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // ureq 기본값은 Rustls + 내장 인증서 목록이라, Windows TLS와 Windows 인증서 저장소를 명시한다.
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(StdDuration::from_secs(30)))
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("불러오기 실패: {e}"))?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("읽기 실패: {e}"))?;
    if !text.contains("BEGIN:VCALENDAR") {
        return Err("iCal 형식이 아닙니다. 주소를 확인하세요".into());
    }
    Ok(text)
}

/// Windows 글꼴 파일을 메모리 매핑한다. 파일 전체를 읽지 않고
/// 실제로 그리는 글자 부분만 메모리에 올라오며, 다른 프로그램과 공유된다.
fn map_font(file: &str) -> Option<&'static [u8]> {
    // 실험용: GCAL_EXP_READ_FONTS가 있으면 예전처럼 파일 전체를 힙으로 읽는다.
    if std::env::var_os("GCAL_EXP_READ_FONTS").is_some() {
        let bytes = std::fs::read(format!(r"C:\Windows\Fonts\{file}")).ok()?;
        return Some(Box::leak(bytes.into_boxed_slice()));
    }
    let f = std::fs::File::open(format!(r"C:\Windows\Fonts\{file}")).ok()?;
    let map = unsafe { memmap2::Mmap::map(&f) }.ok()?;
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    Some(&map[..])
}

/// 한글·영문은 맑은 고딕, 아이콘(⚙ ↻ ⏴ ⏵ 📍)은 Segoe UI Symbol.
fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::empty();
    for (name, file) in [
        ("malgun", "malgun.ttf"),
        ("segoe-ui", "segoeui.ttf"), // 맑은 고딕이 없을 때 대비
        ("segoe-symbol", "seguisym.ttf"),
    ] {
        let Some(bytes) = map_font(file) else { continue };
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.into());
        }
    }
    ctx.set_fonts(fonts);
}

fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("gcal-widget")
}

/// 캘린더(주소)마다 캐시 파일 하나. 파일 이름은 주소의 FNV-1a 해시라 주소가 드러나지 않는다.
fn cache_path(url: &str) -> PathBuf {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    data_dir().join(format!("cache-{h:016x}.ics"))
}

fn save_cache(url: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir())?;
    std::fs::write(cache_path(url), text)
}

fn reg(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn autostart_enabled() -> bool {
    reg(&["query", RUN_KEY, "/v", RUN_NAME])
}

fn set_autostart(on: bool) {
    if on {
        if let Ok(exe) = std::env::current_exe() {
            let value = format!("\"{}\"", exe.display());
            reg(&["add", RUN_KEY, "/v", RUN_NAME, "/t", "REG_SZ", "/d", &value, "/f"]);
        }
    } else {
        reg(&["delete", RUN_KEY, "/v", RUN_NAME, "/f"]);
    }
}

fn local_midnight(d: NaiveDate) -> DateTime<Local> {
    Local
        .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .unwrap_or_else(Local::now)
}

fn first_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap()
}

fn add_months(first: NaiveDate, delta: i32) -> NaiveDate {
    let total = first.year() * 12 + first.month0() as i32 + delta;
    NaiveDate::from_ymd_opt(total.div_euclid(12), total.rem_euclid(12) as u32 + 1, 1).unwrap()
}

fn days_in_month(first: NaiveDate) -> i64 {
    (add_months(first, 1) - first).num_days()
}

fn weekday_name(d: NaiveDate) -> &'static str {
    WEEKDAYS[d.weekday().num_days_from_sunday() as usize]
}

fn weekday_color(i: usize) -> Color32 {
    match i {
        0 => Color32::from_rgb(255, 120, 115),
        6 => Color32::from_rgb(120, 165, 255),
        _ => Color32::from_rgb(225, 228, 235),
    }
}

fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    let base = format!("{}월 {}일 ({})", day.month(), day.day(), weekday_name(day));
    match (day - today).num_days() {
        0 => format!("오늘 · {base}"),
        1 => format!("내일 · {base}"),
        _ => base,
    }
}

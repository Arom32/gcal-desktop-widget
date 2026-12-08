// 릴리스 빌드에서는 콘솔 창을 띄우지 않는다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod desktop;
mod ics;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("구글 캘린더 위젯")
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([480.0, 320.0])
            .with_decorations(false) // 제목 표시줄 없음
            .with_transparent(true) // 둥근 모서리·반투명 배경
            .with_resizable(false) // 편집 모드에서만 크기 조절
            .with_taskbar(false) // 작업 표시줄·Alt+Tab에 안 보임
            .with_window_level(egui::WindowLevel::AlwaysOnBottom), // 모든 창 아래
        ..Default::default()
    };
    eframe::run_native(
        "gcal-widget",
        options,
        Box::new(|cc| Ok(Box::new(app::WidgetApp::new(cc)))),
    )
}

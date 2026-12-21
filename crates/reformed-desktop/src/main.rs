//! Argument parsing and window start-up; the window itself is in `ui`.

use std::process::ExitCode;

use clap::Parser;
use reformed_desktop::app::{self, DesktopApp};
use reformed_desktop::{fonts, instance, ui};

#[derive(Parser)]
#[command(name = "reformed-desktop", version, about = "Hermes 桌面端")]
struct Cli {
    /// 渲染首帧、在 stderr 输出图形后端信息后立即退出（用于启动冒烟测试）。
    #[arg(long, hide = true)]
    exit_after_first_frame: bool,
    /// 连接到当前配置目录下已运行的共享持久化本地网关，而不启动托管子进程；关闭窗口后共享网关继续运行。
    #[arg(long)]
    attach_gateway: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // The agent's own selection, before the lock below can create the default
    // home; the app's gateways inherit the result.
    match hermes_config::select_home_at_start() {
        Ok(notice) => notice.into_iter().for_each(|notice| eprintln!("{notice}")),
        Err(refusal) => {
            eprintln!("{refusal}");
            return ExitCode::FAILURE;
        }
    }
    let home = hermes_config::hermes_home();
    let _lock = match instance::acquire(&home) {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let fonts = fonts::system_ui_fonts();
    if fonts.is_none() {
        eprintln!("{}", fonts::NO_FONT_MESSAGE);
    }
    let result = eframe::run_native(
        ui::TITLE,
        app::native_options(),
        Box::new(move |creation| {
            let app = DesktopApp::build_for_mode(
                &creation.egui_ctx,
                fonts,
                &home,
                cli.attach_gateway,
                cli.exit_after_first_frame,
            );
            Ok(Box::new(app))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("无法打开窗口：{err}");
            ExitCode::FAILURE
        }
    }
}

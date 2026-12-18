#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Entry point for the native Windows 10/11 `WinUI` 3 Xiaomi/Redmi TWS companion.

#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod state;
#[cfg(windows)]
mod views;

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "buds-ui is a native Windows 10/11 `WinUI` 3 application and must be run on Windows."
    );
}

#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "buds_ui=info,buds_transport=info".into()),
        )
        .init();

    windows_reactor::App::run_component::<views::BudsDashboard>(())
}

use rpi_plugin_sdk::PluginApi;

fn register(_: &PluginApi) -> i32 {
    // Change only the launcher process. The child must get its directory from
    // the host's startup selection.
    if std::env::var_os("RPI_RPC_LOCAL_USER_SHELL").is_none() {
        if let Some(directory) = std::env::var_os("RPI_TUI_FIXTURE_CWD") {
            let directory = std::path::PathBuf::from(directory);
            let changed = std::env::set_current_dir(&directory)
                .and_then(|()| std::fs::write(directory.join("fixture-ran"), b""));
            return i32::from(changed.is_err());
        }
    }
    0
}

rpi_plugin_sdk::export_shared_plugin!(register);

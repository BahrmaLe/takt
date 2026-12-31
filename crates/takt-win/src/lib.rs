pub mod dialog;
pub mod guards;
pub mod inject;
pub mod layout;
pub mod lookup;
pub mod path_click;
pub mod switcher;
pub mod touchpad;

pub use dialog::{copy_selected_paths, jump_dialog_to_path, launch_shell_target};
pub use guards::{
    handle_shell_window_created, kill_myasus_if_f12_triggered, should_block_myasus_cmdline,
    signal_quicknote, trim_working_set, HotCornerState, TopRightHotCornerState,
};
pub use inject::{
    clipboard_get_text, clipboard_set_text, convert_line_via_clipboard, replace_in_place,
    send_alt_f4, send_alt_mask, send_ctrl_click, send_ctrl_vk, send_ctrl_vk_sc, send_ctrl_wheel,
    send_unicode_text, send_vk, send_win_shift_s, TAKT_EXTRA_INFO,
};
pub use layout::{
    foreground_context, foreground_context_fast, is_active_layout_ru, is_browser_exe,
    is_dialog_32770, is_file_manager, is_focused_password_control, is_launcher_exe,
    is_telegram_media_viewer_foreground, switch_window_layout, turn_off_capslock_if_on,
    ForegroundCtx,
};
pub use lookup::{
    build_loading_card, evaluate_offline_lookup, extract_token_at_cursor, lookup_text_hybrid,
    translate_en_ru_online, LookupCard,
};
pub use path_click::{extract_existing_path, open_folder_in_arke, resolve_path_at_point};
pub use switcher::{
    activate_window_reliably, build_strip_labels, clip_tile_rects, compute_expose_layout,
    decide_commit_steps, dwm_source_offset, enumerate_switchable_apps, lerp_rect, resolve_target,
    rubber_band, to_visual, LiveApp, SpatialAppStrip, Spring1D, StripApp, SwitchResult,
};
pub use touchpad::{
    register_touchpad_raw_input, FingerContact, GestureAxis, GestureTracker, GestureUpdate,
    PinchTracker, TouchFrame, TouchpadEngine,
};

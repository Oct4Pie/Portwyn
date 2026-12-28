//! Application-controller services shared by the native `Portwyn` binary.

pub mod app_bundles;
pub mod app_health;
#[cfg(target_os = "macos")]
pub mod app_install;
pub mod app_updates;
pub mod app_version;
pub mod app_window_handoff;
mod archive_preflight;
mod archive_tool;
pub mod background_pacing;
pub mod bundle_resources;
pub mod data_removal;
pub mod dependency_model;
pub mod desktop_geometry;
pub mod developer_access;
pub mod direct_scanout;
pub mod disk_recovery;
pub mod disk_recovery_service;
pub mod disk_store;
pub mod display_scale;
pub mod display_sleep;
pub mod first_hour;
pub mod frame_pacing;
pub mod guest_controls;
pub mod guest_input;
pub mod help_links;
pub mod heroic_package;
pub mod home_state;
mod idle_preparation;
pub mod launch_settings;
pub mod library_art;
pub mod library_grid;
pub mod library_model;
pub mod library_presentation;
pub mod linux_games;
pub mod mac_info;
pub mod mac_notifications;
pub mod machine_storage;
mod metadata_undo;
mod network_path;
pub mod optional_download;
pub mod picture_in_picture;
pub mod player_message;
pub mod player_notice;
mod prepared_device;
pub mod prepared_pieces;
pub mod prepared_shaders;
mod private_storage;
pub mod qualification_persistence;
pub mod rating_prompt;
#[cfg(target_os = "macos")]
pub mod read_wake;
mod refresh_schedule;
pub mod route_switch;
pub mod runtime_migration;
pub mod runtime_store;
#[cfg(test)]
mod saved_settings_tests;
mod seed_index;
mod session_log;
pub mod settings_apply;
pub mod settings_model;
mod settings_resources;
pub mod setup_control;
mod shader_activity;
mod shader_cache_limit;
pub mod shader_hygiene;
#[cfg(any(target_os = "macos", all(unix, test)))]
pub mod single_instance;
mod start_adjustments;
pub mod start_failure;
mod storage_capacity;
pub use storage_capacity::{
    DiskUnit, disk_gib_from, disk_gib_from_entry, disk_size_in, disk_size_label, human_bytes,
    largest_disk_gib, memory_label,
};
pub mod cold_compilation;
pub mod community_compat;
pub mod community_events;
pub mod community_insights;
pub mod crash_reports;
pub mod game_crashes;
pub mod game_settings;
#[cfg(target_os = "macos")]
pub mod guest_image;
pub mod guest_text;
pub mod incidents;
pub mod online_multiplayer;
mod service_download;
mod storage_retention;
pub mod system_quit;
pub mod telemetry;
mod telemetry_actual;
mod telemetry_gpu;
mod telemetry_handoffs;
mod telemetry_load;
mod telemetry_present;
pub mod telemetry_presentation;
pub mod telemetry_runtime;
pub mod telemetry_store;
mod telemetry_upload;
#[cfg(any(test, feature = "developer-tools"))]
pub mod test_runtime_setup;
pub mod title_names;
pub mod title_recommendations;
pub mod title_routes;
pub mod upload_identity;
pub mod vm_controller;
mod vm_output;
mod vm_process;
pub mod vm_service;
pub mod window_ipc;

use serde::{Deserialize, Serialize};
use tauri::{LogicalPosition, LogicalSize, PhysicalPosition, Position, Size, WebviewWindow};

use crate::models::AppSettings;

pub const OVERLAY_WINDOW_LABEL: &str = "recording-overlay";
pub const OVERLAY_DEFAULT_WIDTH: f64 = 240.0;
pub const OVERLAY_DEFAULT_HEIGHT: f64 = 52.0;
pub const OVERLAY_MIN_WIDTH: f64 = 220.0;
pub const OVERLAY_MAX_WIDTH: f64 = 260.0;
pub const OVERLAY_MIN_HEIGHT: f64 = 52.0;
pub const OVERLAY_MAX_HEIGHT: f64 = 52.0;
pub const OVERLAY_EDGE_MARGIN: f64 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalSizeSpec {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PhysicalRectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PhysicalRectF {
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn intersection_area(&self, other: &PhysicalRectF) -> f64 {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            0.0
        } else {
            (right - left) * (bottom - top)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorArea {
    pub work_area: PhysicalRectF,
    pub scale_factor: f64,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedOverlayGeometry {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub scale_factor: Option<f64>,
}

impl SavedOverlayGeometry {
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            x: settings.recording_overlay_x,
            y: settings.recording_overlay_y,
            width: settings.recording_overlay_width,
            height: settings.recording_overlay_height,
            scale_factor: settings.recording_overlay_scale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResolvedOverlayPlacement {
    pub physical_x: i32,
    pub physical_y: i32,
    pub logical_x: f64,
    pub logical_y: f64,
    pub logical_width: f64,
    pub logical_height: f64,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingOverlayConfig {
    pub default_width: f64,
    pub default_height: f64,
    pub min_width: f64,
    pub max_width: f64,
    pub min_height: f64,
    pub max_height: f64,
    pub edge_margin: f64,
    pub supports_transparency: bool,
    pub theme: String,
    pub locale: String,
}

pub fn detect_transparency_support(
    is_linux: bool,
    force_opaque: Option<&str>,
    webkit_disable_compositing: Option<&str>,
    wayland_display: Option<&str>,
    session_type: Option<&str>,
    current_desktop: Option<&str>,
) -> bool {
    if !is_linux {
        return true;
    }
    let is_truthy = |v: Option<&str>| {
        v.map(|s| {
            let trimmed = s.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
    };
    if is_truthy(force_opaque) || is_truthy(webkit_disable_compositing) {
        return false;
    }
    if wayland_display.map(|s| !s.trim().is_empty()).unwrap_or(false) {
        return true;
    }
    if session_type
        .map(|s| s.trim().eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
    {
        return true;
    }
    if let Some(desktop) = current_desktop {
        let lower = desktop.to_ascii_lowercase();
        const COMPOSITED_DESKTOPS: &[&str] = &[
            "gnome", "kde", "plasma", "xfce", "cinnamon", "mate", "budgie", "pantheon", "cosmic",
            "hyprland", "sway", "unity", "deepin", "lxqt",
        ];
        if COMPOSITED_DESKTOPS.iter().any(|d| lower.contains(d)) {
            return true;
        }
    }
    false
}

pub fn runtime_supports_transparency() -> bool {
    let is_linux = cfg!(target_os = "linux");
    if !is_linux {
        return true;
    }
    let force_opaque = std::env::var("NOTELET_OVERLAY_OPAQUE").ok();
    let webkit_disable = std::env::var("WEBKIT_DISABLE_COMPOSITING_MODE").ok();
    let wayland = std::env::var("WAYLAND_DISPLAY").ok();
    let session = std::env::var("XDG_SESSION_TYPE").ok();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    detect_transparency_support(
        true,
        force_opaque.as_deref(),
        webkit_disable.as_deref(),
        wayland.as_deref(),
        session.as_deref(),
        desktop.as_deref(),
    )
}

pub fn overlay_config(theme: &str, locale: &str) -> RecordingOverlayConfig {
    let theme = match theme {
        "dark" => "dark",
        "system" => "system",
        _ => "light",
    };
    let locale = if locale == "en" { "en" } else { "ja" };
    RecordingOverlayConfig {
        default_width: OVERLAY_DEFAULT_WIDTH,
        default_height: OVERLAY_DEFAULT_HEIGHT,
        min_width: OVERLAY_MIN_WIDTH,
        max_width: OVERLAY_MAX_WIDTH,
        min_height: OVERLAY_MIN_HEIGHT,
        max_height: OVERLAY_MAX_HEIGHT,
        edge_margin: OVERLAY_EDGE_MARGIN,
        supports_transparency: runtime_supports_transparency(),
        theme: theme.to_string(),
        locale: locale.to_string(),
    }
}

fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.1 && scale <= 10.0 {
        scale
    } else {
        1.0
    }
}

pub fn clamp_overlay_size(width: f64, height: f64) -> LogicalSizeSpec {
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        OVERLAY_DEFAULT_WIDTH
    };
    let h = if height.is_finite() && height > 0.0 {
        height
    } else {
        OVERLAY_DEFAULT_HEIGHT
    };
    LogicalSizeSpec {
        width: w.clamp(OVERLAY_MIN_WIDTH, OVERLAY_MAX_WIDTH).round(),
        height: h.clamp(OVERLAY_MIN_HEIGHT, OVERLAY_MAX_HEIGHT).round(),
    }
}

pub fn clamp_to_monitor(
    phys_x: f64,
    phys_y: f64,
    monitor: &MonitorArea,
    size: LogicalSizeSpec,
) -> ResolvedOverlayPlacement {
    let scale = sanitize_scale(monitor.scale_factor);
    let clamped_size = clamp_overlay_size(size.width, size.height);
    let phys_w = (clamped_size.width * scale).round();
    let phys_h = (clamped_size.height * scale).round();

    let min_x = monitor.work_area.x;
    let min_y = monitor.work_area.y;
    let max_x = (monitor.work_area.right() - phys_w).max(min_x);
    let max_y = (monitor.work_area.bottom() - phys_h).max(min_y);

    let clamped_x = phys_x.clamp(min_x, max_x).round();
    let clamped_y = phys_y.clamp(min_y, max_y).round();

    ResolvedOverlayPlacement {
        physical_x: clamped_x as i32,
        physical_y: clamped_y as i32,
        logical_x: clamped_x / scale,
        logical_y: clamped_y / scale,
        logical_width: clamped_size.width,
        logical_height: clamped_size.height,
        scale_factor: scale,
    }
}

pub fn default_placement_on_monitor(
    monitor: &MonitorArea,
    size: LogicalSizeSpec,
) -> ResolvedOverlayPlacement {
    let scale = sanitize_scale(monitor.scale_factor);
    let clamped_size = clamp_overlay_size(size.width, size.height);
    let phys_w = (clamped_size.width * scale).round();
    let phys_h = (clamped_size.height * scale).round();
    let margin = (OVERLAY_EDGE_MARGIN * scale).round();

    let target_x = monitor.work_area.right() - phys_w - margin;
    let target_y = monitor.work_area.bottom() - phys_h - margin;
    clamp_to_monitor(target_x, target_y, monitor, clamped_size)
}

fn find_best_overlapping_monitor<'a>(
    rect: &PhysicalRectF,
    monitors: &'a [MonitorArea],
) -> Option<&'a MonitorArea> {
    let mut best: Option<(&MonitorArea, f64)> = None;
    for monitor in monitors {
        let area = rect.intersection_area(&monitor.work_area);
        if area > 0.0 {
            match best {
                Some((_, best_area)) if area <= best_area => {}
                _ => best = Some((monitor, area)),
            }
        }
    }
    best.map(|(m, _)| m)
}

pub fn resolve_overlay_placement(
    saved: &SavedOverlayGeometry,
    monitors: &[MonitorArea],
) -> Option<ResolvedOverlayPlacement> {
    let primary = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())?;

    let size = clamp_overlay_size(
        saved.width.unwrap_or(OVERLAY_DEFAULT_WIDTH),
        saved.height.unwrap_or(OVERLAY_DEFAULT_HEIGHT),
    );

    if let (Some(saved_x), Some(saved_y)) = (saved.x, saved.y) {
        if saved_x.is_finite() && saved_y.is_finite() {
            let saved_scale = saved
                .scale_factor
                .filter(|s| s.is_finite() && *s > 0.1 && *s <= 10.0)
                .unwrap_or_else(|| sanitize_scale(primary.scale_factor));

            let cand_x = saved_x * saved_scale;
            let cand_y = saved_y * saved_scale;
            let cand_rect = PhysicalRectF {
                x: cand_x,
                y: cand_y,
                width: (size.width * saved_scale).round(),
                height: (size.height * saved_scale).round(),
            };

            if let Some(target_monitor) = find_best_overlapping_monitor(&cand_rect, monitors) {
                return Some(clamp_to_monitor(cand_x, cand_y, target_monitor, size));
            }
        }
    }

    Some(default_placement_on_monitor(primary, size))
}

pub fn reclamp_physical_position(
    phys_x: f64,
    phys_y: f64,
    size: LogicalSizeSpec,
    current_scale: f64,
    monitors: &[MonitorArea],
) -> Option<ResolvedOverlayPlacement> {
    let primary = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())?;
    let clamped_size = clamp_overlay_size(size.width, size.height);
    let scale = sanitize_scale(current_scale);

    if phys_x.is_finite() && phys_y.is_finite() {
        let cand_rect = PhysicalRectF {
            x: phys_x,
            y: phys_y,
            width: (clamped_size.width * scale).round(),
            height: (clamped_size.height * scale).round(),
        };
        if let Some(target_monitor) = find_best_overlapping_monitor(&cand_rect, monitors) {
            return Some(clamp_to_monitor(phys_x, phys_y, target_monitor, clamped_size));
        }
    }

    Some(default_placement_on_monitor(primary, clamped_size))
}

pub fn is_placement_within_any_monitor(
    placement: &ResolvedOverlayPlacement,
    monitors: &[MonitorArea],
) -> bool {
    let phys_w = (placement.logical_width * placement.scale_factor).round();
    let phys_h = (placement.logical_height * placement.scale_factor).round();
    let px = placement.physical_x as f64;
    let py = placement.physical_y as f64;

    monitors.iter().any(|m| {
        px >= m.work_area.x - 1.0
            && py >= m.work_area.y - 1.0
            && px + phys_w <= m.work_area.right() + 1.0
            && py + phys_h <= m.work_area.bottom() + 1.0
    })
}

pub fn store_placement_in_settings(settings: &mut AppSettings, placement: &ResolvedOverlayPlacement) {
    settings.recording_overlay_x = Some(placement.logical_x);
    settings.recording_overlay_y = Some(placement.logical_y);
    settings.recording_overlay_width = Some(placement.logical_width);
    settings.recording_overlay_height = Some(placement.logical_height);
    settings.recording_overlay_scale = Some(placement.scale_factor);
}

fn monitor_to_area(monitor: &tauri::Monitor, is_primary: bool) -> MonitorArea {
    let wa = monitor.work_area();
    let (x, y, w, h) = if wa.size.width > 0 && wa.size.height > 0 {
        (
            wa.position.x as f64,
            wa.position.y as f64,
            wa.size.width as f64,
            wa.size.height as f64,
        )
    } else {
        let pos = monitor.position();
        let sz = monitor.size();
        (
            pos.x as f64,
            pos.y as f64,
            sz.width as f64,
            sz.height as f64,
        )
    };
    MonitorArea {
        work_area: PhysicalRectF {
            x,
            y,
            width: w,
            height: h,
        },
        scale_factor: sanitize_scale(monitor.scale_factor()),
        is_primary,
    }
}

pub fn collect_monitor_areas(app: &tauri::AppHandle) -> Vec<MonitorArea> {
    let primary = app.primary_monitor().ok().flatten();
    let primary_key = primary.as_ref().map(|m| (*m.position(), *m.size()));
    let mut areas = Vec::new();

    if let Ok(monitors) = app.available_monitors() {
        for m in monitors {
            let key = (*m.position(), *m.size());
            let is_primary = primary_key.map(|pk| pk == key).unwrap_or(false);
            areas.push(monitor_to_area(&m, is_primary));
        }
    }

    if areas.is_empty() {
        if let Some(m) = primary {
            areas.push(monitor_to_area(&m, true));
        }
    }

    areas
}

pub fn apply_window_constraints(win: &WebviewWindow) {
    #[cfg(desktop)]
    let _ = win.set_decorations(false);
    let _ = win.set_min_size(Some(Size::Logical(LogicalSize::new(
        OVERLAY_MIN_WIDTH,
        OVERLAY_MIN_HEIGHT,
    ))));
    let _ = win.set_max_size(Some(Size::Logical(LogicalSize::new(
        OVERLAY_MAX_WIDTH,
        OVERLAY_MAX_HEIGHT,
    ))));
}

pub fn apply_window_placement(win: &WebviewWindow, placement: &ResolvedOverlayPlacement) {
    apply_window_constraints(win);
    let _ = win.set_size(Size::Logical(LogicalSize::new(
        placement.logical_width,
        placement.logical_height,
    )));
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(
        placement.physical_x,
        placement.physical_y,
    )));
}

pub fn show_overlay_window(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &mut AppSettings,
) -> Option<ResolvedOverlayPlacement> {
    let placement = restore_and_apply_overlay_geometry(app, win, settings);
    let _ = win.show();
    // Linux GTK/WebKitGTK (X11 & Wayland) may ignore or inflate size/bounds while unmapped;
    // re-applying logical size & constraints immediately after show keeps the exact height.
    #[cfg(target_os = "linux")]
    if let Some(ref p) = placement {
        apply_window_placement(win, p);
    }
    placement
}

pub fn restore_and_apply_overlay_geometry(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &mut AppSettings,
) -> Option<ResolvedOverlayPlacement> {
    let monitors = collect_monitor_areas(app);
    let saved = SavedOverlayGeometry::from_settings(settings);
    let placement = resolve_overlay_placement(&saved, &monitors)?;
    apply_window_placement(win, &placement);
    store_placement_in_settings(settings, &placement);
    Some(placement)
}

pub fn record_overlay_moved(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    pos: PhysicalPosition<i32>,
    settings: &mut AppSettings,
) -> bool {
    if !win.is_visible().unwrap_or(false) {
        return false;
    }
    let Ok(scale) = win.scale_factor() else {
        return false;
    };
    let scale = sanitize_scale(scale);
    let logical: LogicalPosition<f64> = pos.to_logical(scale);
    if !logical.x.is_finite() || !logical.y.is_finite() {
        return false;
    }

    let size = clamp_overlay_size(
        settings
            .recording_overlay_width
            .unwrap_or(OVERLAY_DEFAULT_WIDTH),
        settings
            .recording_overlay_height
            .unwrap_or(OVERLAY_DEFAULT_HEIGHT),
    );
    let monitors = collect_monitor_areas(app);
    if !monitors.is_empty() {
        let cand_rect = PhysicalRectF {
            x: pos.x as f64,
            y: pos.y as f64,
            width: (size.width * scale).round(),
            height: (size.height * scale).round(),
        };
        if find_best_overlapping_monitor(&cand_rect, &monitors).is_none() {
            return false;
        }
    }

    settings.recording_overlay_x = Some(logical.x);
    settings.recording_overlay_y = Some(logical.y);
    settings.recording_overlay_scale = Some(scale);
    true
}

pub fn save_overlay_position_from_window(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &mut AppSettings,
) -> bool {
    let Ok(pos) = win.outer_position() else {
        return false;
    };
    record_overlay_moved(app, win, pos, settings)
}

pub fn handle_overlay_scale_factor_changed(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    new_scale: f64,
    settings: &mut AppSettings,
) -> Option<ResolvedOverlayPlacement> {
    let monitors = collect_monitor_areas(app);
    let size = clamp_overlay_size(
        settings
            .recording_overlay_width
            .unwrap_or(OVERLAY_DEFAULT_WIDTH),
        settings
            .recording_overlay_height
            .unwrap_or(OVERLAY_DEFAULT_HEIGHT),
    );
    let placement = if let Ok(pos) = win.outer_position() {
        reclamp_physical_position(pos.x as f64, pos.y as f64, size, new_scale, &monitors)?
    } else {
        let saved = SavedOverlayGeometry::from_settings(settings);
        resolve_overlay_placement(&saved, &monitors)?
    };
    apply_window_placement(win, &placement);
    store_placement_in_settings(settings, &placement);
    Some(placement)
}

pub fn resize_overlay_window(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &mut AppSettings,
    req_width: f64,
    req_height: f64,
) -> Option<ResolvedOverlayPlacement> {
    let clamped_size = clamp_overlay_size(req_width, req_height);
    settings.recording_overlay_width = Some(clamped_size.width);
    settings.recording_overlay_height = Some(clamped_size.height);

    let monitors = collect_monitor_areas(app);
    let current_scale = win
        .scale_factor()
        .map(sanitize_scale)
        .unwrap_or_else(|_| settings.recording_overlay_scale.unwrap_or(1.0));

    let placement = if let Ok(pos) = win.outer_position() {
        reclamp_physical_position(
            pos.x as f64,
            pos.y as f64,
            clamped_size,
            current_scale,
            &monitors,
        )
    } else {
        let saved = SavedOverlayGeometry::from_settings(settings);
        resolve_overlay_placement(&saved, &monitors)
    }?;

    apply_window_placement(win, &placement);
    store_placement_in_settings(settings, &placement);
    Some(placement)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(x: f64, y: f64, w: f64, h: f64, scale: f64, is_primary: bool) -> MonitorArea {
        MonitorArea {
            work_area: PhysicalRectF {
                x,
                y,
                width: w,
                height: h,
            },
            scale_factor: scale,
            is_primary,
        }
    }

    #[test]
    fn tauri_conf_matches_overlay_constants() {
        let raw = include_str!("../tauri.conf.json");
        let parsed: serde_json::Value = serde_json::from_str(raw).expect("valid tauri.conf.json");
        let windows = parsed["app"]["windows"].as_array().expect("windows array");
        let overlay = windows
            .iter()
            .find(|w| w["label"] == OVERLAY_WINDOW_LABEL)
            .expect("recording-overlay window config");

        assert_eq!(overlay["width"].as_f64(), Some(OVERLAY_DEFAULT_WIDTH));
        assert_eq!(overlay["height"].as_f64(), Some(OVERLAY_DEFAULT_HEIGHT));
        assert_eq!(overlay["minWidth"].as_f64(), Some(OVERLAY_MIN_WIDTH));
        assert_eq!(overlay["minHeight"].as_f64(), Some(OVERLAY_MIN_HEIGHT));
        assert_eq!(overlay["maxWidth"].as_f64(), Some(OVERLAY_MAX_WIDTH));
        assert_eq!(overlay["maxHeight"].as_f64(), Some(OVERLAY_MAX_HEIGHT));
        assert_eq!(overlay["decorations"].as_bool(), Some(false));
    }

    #[test]
    fn overlay_config_sanitizes_theme_and_locale_values() {
        assert_eq!(overlay_config("dark", "ja").theme, "dark");
        assert_eq!(overlay_config("system", "en").theme, "system");
        assert_eq!(overlay_config("light", "ja").theme, "light");
        assert_eq!(overlay_config("unknown", "en").theme, "light");

        assert_eq!(overlay_config("dark", "en").locale, "en");
        assert_eq!(overlay_config("dark", "ja").locale, "ja");
        assert_eq!(overlay_config("dark", "unknown").locale, "ja");
    }

    #[test]
    fn transparency_support_detection_for_linux_and_other_platforms() {
        // Windows / macOS always support overlay transparency
        assert!(detect_transparency_support(
            false,
            Some("1"),
            Some("1"),
            None,
            Some("x11"),
            None
        ));

        // Linux Wayland supports transparency unless explicitly disabled
        assert!(detect_transparency_support(
            true,
            None,
            None,
            Some("wayland-0"),
            Some("wayland"),
            Some("ubuntu:GNOME")
        ));
        assert!(!detect_transparency_support(
            true,
            None,
            Some("1"),
            Some("wayland-0"),
            Some("wayland"),
            Some("ubuntu:GNOME")
        ));
        assert!(!detect_transparency_support(
            true,
            Some("true"),
            None,
            Some("wayland-0"),
            Some("wayland"),
            Some("ubuntu:GNOME")
        ));

        // Linux X11 with composited DE (GNOME/KDE) supports transparency
        assert!(detect_transparency_support(
            true,
            None,
            None,
            None,
            Some("x11"),
            Some("ubuntu:GNOME")
        ));

        // Linux bare X11 without known compositor falls back to opaque
        assert!(!detect_transparency_support(
            true,
            None,
            None,
            None,
            Some("x11"),
            None
        ));
        assert!(!detect_transparency_support(
            true,
            None,
            None,
            None,
            Some("x11"),
            Some("i3")
        ));
    }

    #[test]
    fn clamp_overlay_size_bounds_and_invalid_inputs() {
        let normal = clamp_overlay_size(OVERLAY_DEFAULT_WIDTH, OVERLAY_DEFAULT_HEIGHT);
        assert_eq!(normal.width, OVERLAY_DEFAULT_WIDTH);
        assert_eq!(normal.height, OVERLAY_DEFAULT_HEIGHT);

        let too_small = clamp_overlay_size(100.0, 10.0);
        assert_eq!(too_small.width, OVERLAY_MIN_WIDTH);
        assert_eq!(too_small.height, OVERLAY_MIN_HEIGHT);

        let too_large = clamp_overlay_size(900.0, 400.0);
        assert_eq!(too_large.width, OVERLAY_MAX_WIDTH);
        assert_eq!(too_large.height, OVERLAY_MAX_HEIGHT);

        let invalid = clamp_overlay_size(f64::NAN, -50.0);
        assert_eq!(invalid.width, OVERLAY_DEFAULT_WIDTH);
        assert_eq!(invalid.height, OVERLAY_DEFAULT_HEIGHT);
    }

    #[test]
    fn default_placement_uses_primary_bottom_right_within_work_area() {
        // 1920x1080 screen with 48px bottom taskbar -> work_area height 1032
        let monitors = vec![monitor(0.0, 0.0, 1920.0, 1032.0, 1.0, true)];
        let placement = resolve_overlay_placement(&SavedOverlayGeometry::default(), &monitors)
            .expect("placement");

        assert_eq!(
            placement.physical_x,
            (1920.0 - OVERLAY_DEFAULT_WIDTH - OVERLAY_EDGE_MARGIN) as i32
        );
        assert_eq!(
            placement.physical_y,
            (1032.0 - OVERLAY_DEFAULT_HEIGHT - OVERLAY_EDGE_MARGIN) as i32
        );
        assert!(is_placement_within_any_monitor(&placement, &monitors));
    }

    #[test]
    fn scale_change_150_to_100_keeps_overlay_visible() {
        // Record at 150% scale on 1920x1080 physical display (1280x720 logical)
        let monitors_150 = vec![monitor(0.0, 0.0, 1920.0, 1080.0, 1.5, true)];
        let at_150 = resolve_overlay_placement(&SavedOverlayGeometry::default(), &monitors_150)
            .expect("initial 150% placement");
        assert!(is_placement_within_any_monitor(&at_150, &monitors_150));

        // Stop & save logical coordinates + scale 1.5
        let saved = SavedOverlayGeometry {
            x: Some(at_150.logical_x),
            y: Some(at_150.logical_y),
            width: Some(at_150.logical_width),
            height: Some(at_150.logical_height),
            scale_factor: Some(at_150.scale_factor),
        };

        // Switch display scale to 100% and re-record
        let monitors_100 = vec![monitor(0.0, 0.0, 1920.0, 1080.0, 1.0, true)];
        let at_100 = resolve_overlay_placement(&saved, &monitors_100).expect("restored 100%");
        assert!(is_placement_within_any_monitor(&at_100, &monitors_100));
        assert_eq!(at_100.scale_factor, 1.0);
    }

    #[test]
    fn scale_change_100_to_150_clamps_bottom_right_into_visible_area() {
        // Saved near bottom-right at 100% on 1920x1080
        let saved = SavedOverlayGeometry {
            x: Some(1630.0),
            y: Some(1015.0),
            width: Some(OVERLAY_DEFAULT_WIDTH),
            height: Some(OVERLAY_DEFAULT_HEIGHT),
            scale_factor: Some(1.0),
        };

        // Display switches to 150% -> physical size becomes larger (414x78)
        let monitors_150 = vec![monitor(0.0, 0.0, 1920.0, 1080.0, 1.5, true)];
        let restored = resolve_overlay_placement(&saved, &monitors_150).expect("clamped 150%");

        assert!(is_placement_within_any_monitor(&restored, &monitors_150));
        assert!(
            restored.physical_x + (restored.logical_width * 1.5).round() as i32 <= 1920
        );
        assert!(
            restored.physical_y + (restored.logical_height * 1.5).round() as i32 <= 1080
        );
    }

    #[test]
    fn external_monitor_disconnected_falls_back_to_primary_bottom_right() {
        // Saved on secondary monitor at x=2400 (right of 1920px primary)
        let saved = SavedOverlayGeometry {
            x: Some(2400.0),
            y: Some(500.0),
            width: Some(OVERLAY_DEFAULT_WIDTH),
            height: Some(OVERLAY_DEFAULT_HEIGHT),
            scale_factor: Some(1.0),
        };

        // Only primary monitor remains after external monitor is unplugged
        let monitors = vec![monitor(0.0, 0.0, 1920.0, 1040.0, 1.0, true)];
        let restored = resolve_overlay_placement(&saved, &monitors).expect("fallback");
        let expected = default_placement_on_monitor(
            &monitors[0],
            LogicalSizeSpec {
                width: OVERLAY_DEFAULT_WIDTH,
                height: OVERLAY_DEFAULT_HEIGHT,
            },
        );

        assert_eq!(restored, expected);
        assert!(is_placement_within_any_monitor(&restored, &monitors));
    }

    #[test]
    fn secondary_monitor_connected_preserves_position_including_negative_coords() {
        let left_monitor = monitor(-1920.0, 0.0, 1920.0, 1080.0, 1.0, false);
        let primary = monitor(0.0, 0.0, 1920.0, 1080.0, 1.0, true);
        let monitors = vec![left_monitor, primary];

        let saved = SavedOverlayGeometry {
            x: Some(-600.0),
            y: Some(400.0),
            width: Some(OVERLAY_DEFAULT_WIDTH),
            height: Some(OVERLAY_DEFAULT_HEIGHT),
            scale_factor: Some(1.0),
        };

        let restored = resolve_overlay_placement(&saved, &monitors).expect("left monitor");
        assert_eq!(restored.physical_x, -600);
        assert_eq!(restored.physical_y, 400);
        assert!(is_placement_within_any_monitor(&restored, &monitors));
    }

    #[test]
    fn invalid_or_minimized_sentinel_coordinates_fall_back_to_primary() {
        let monitors = vec![monitor(0.0, 0.0, 1920.0, 1080.0, 1.0, true)];
        let sentinel = SavedOverlayGeometry {
            x: Some(-32000.0),
            y: Some(-32000.0),
            width: None,
            height: None,
            scale_factor: Some(1.0),
        };
        let restored = resolve_overlay_placement(&sentinel, &monitors).expect("fallback");
        assert!(is_placement_within_any_monitor(&restored, &monitors));
        assert!(restored.physical_x >= 0 && restored.physical_y >= 0);

        let nan_saved = SavedOverlayGeometry {
            x: Some(f64::NAN),
            y: Some(f64::INFINITY),
            width: None,
            height: None,
            scale_factor: None,
        };
        let restored_nan = resolve_overlay_placement(&nan_saved, &monitors).expect("fallback nan");
        assert!(is_placement_within_any_monitor(&restored_nan, &monitors));
    }

    #[test]
    fn reclamp_after_scale_change_keeps_overlay_in_bounds() {
        let monitors = vec![monitor(0.0, 0.0, 1920.0, 1080.0, 2.0, true)];
        let size = LogicalSizeSpec {
            width: OVERLAY_DEFAULT_WIDTH,
            height: OVERLAY_DEFAULT_HEIGHT,
        };
        // Window sits near right/bottom edge before scale doubled to 2.0
        let reclamped =
            reclamp_physical_position(1700.0, 1020.0, size, 2.0, &monitors).expect("reclamped");
        assert!(is_placement_within_any_monitor(&reclamped, &monitors));
        assert_eq!(reclamped.physical_x, 1920 - (OVERLAY_DEFAULT_WIDTH * 2.0) as i32);
        assert_eq!(reclamped.physical_y, 1080 - (OVERLAY_DEFAULT_HEIGHT * 2.0) as i32);
    }
}

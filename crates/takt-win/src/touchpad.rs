//! Precision Touchpad (HID UsagePage `0x0D`, Usage `0x05`) Raw Input parser
//! and continuous 1:1 macOS-Spaces-style 3-finger horizontal gesture tracker.

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::OnceLock;
use std::time::Instant;
use takt_core::TouchpadConfig;
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidP_GetButtonCaps, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps,
    HidP_Input, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, RegisterRawInputDevices, HRAWINPUT, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA,
    RID_INPUT,
};

const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
const HID_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_TOUCHPAD: u16 = 0x05;
const HID_USAGE_X: u16 = 0x30;
const HID_USAGE_Y: u16 = 0x31;
const HID_USAGE_TIP_SWITCH: u16 = 0x42;
const HID_USAGE_CONFIDENCE: u16 = 0x47;
const HID_USAGE_CONTACT_ID: u16 = 0x51;

const SETTLE_REANCHOR_MS: u64 = 12;
const SETTLE_JUMP_LIMIT: f32 = 0.12;
const DEADZONE: f32 = 0.022;
const DRAG_GAIN: f32 = 1.65;
const VERTICAL_DRAG_GAIN: f32 = 2.4;
const HORIZ_BIAS_RATIO: f32 = 1.15;
const VEL_EMA_ALPHA: f32 = 0.45;
const VEL_CLAMP: f32 = 7.0;
const TAP_MAX_MS: u64 = 240;
const TAP_MAX_TRAVEL: f32 = 0.020;
const TAP_COOLDOWN_MS: u64 = 350;
const STALE_PHASE_MS: u64 = 400;
const PINCH_DEADZONE: f32 = 0.032;
const PINCH_STEP: f32 = 0.036;
const PINCH_DOMINANCE_RATIO: f32 = 1.15;
const SCROLL_REJECT_TRAVEL: f32 = 0.055;
const SCROLL_REJECT_RATIO: f32 = 0.65;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureAxis {
    Horizontal,
    VerticalUp,
    VerticalDown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GestureUpdate {
    Start {
        axis: GestureAxis,
        offset_screens: f32,
        velocity: f32,
    },
    Move {
        axis: GestureAxis,
        offset_screens: f32,
        velocity: f32,
    },
    End {
        axis: GestureAxis,
        offset_screens: f32,
        velocity: f32,
    },
    ThreeFingerTap,
    PinchZoom {
        steps: i32,
    },
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FingerContact {
    pub id: u32,
    /// Normalized `[0.0, 1.0]` X coordinate.
    pub x: f32,
    /// Normalized `[0.0, 1.0]` Y coordinate.
    pub y: f32,
    pub tip_down: bool,
    pub confident: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TouchFrame {
    pub fingers: Vec<FingerContact>,
    pub timestamp_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TrackerPhase {
    #[default]
    Idle,
    Pending,
    Dragging(GestureAxis),
}

/// Pure, testable continuous 1:1 3-finger 4-direction gesture tracker.
/// - `Horizontal`: raw hand-space `(cx - anchor_x) * DRAG_GAIN` (LEFT = negative).
/// - `VerticalUp`: `-(cy - anchor_y) * VERTICAL_DRAG_GAIN` (UP = positive progress).
/// - `VerticalDown`: `(cy - anchor_y) * VERTICAL_DRAG_GAIN` (DOWN = positive progress).
#[derive(Debug, Default)]
pub struct GestureTracker {
    phase: TrackerPhase,
    since_ms: u64,
    anchor_x: f32,
    anchor_y: f32,
    prev_x: f32,
    prev_y: f32,
    prev_ms: u64,
    offset_screens: f32,
    velocity: f32,
    max_travel: f32,
    last_tap_ms: u64,
    saw_four_plus: bool,
}

impl GestureTracker {
    pub fn reset(&mut self) {
        self.phase = TrackerPhase::Idle;
        self.since_ms = 0;
        self.anchor_x = 0.0;
        self.anchor_y = 0.0;
        self.prev_x = 0.0;
        self.prev_y = 0.0;
        self.prev_ms = 0;
        self.offset_screens = 0.0;
        self.velocity = 0.0;
        self.max_travel = 0.0;
    }

    fn axis_metric(&self, axis: GestureAxis, cx: f32, cy: f32) -> (f32, f32) {
        match axis {
            GestureAxis::Horizontal => (
                (cx - self.anchor_x) * DRAG_GAIN,
                (cx - self.prev_x) * DRAG_GAIN,
            ),
            GestureAxis::VerticalUp => (
                -(cy - self.anchor_y) * VERTICAL_DRAG_GAIN,
                -(cy - self.prev_y) * VERTICAL_DRAG_GAIN,
            ),
            GestureAxis::VerticalDown => (
                (cy - self.anchor_y) * VERTICAL_DRAG_GAIN,
                (cy - self.prev_y) * VERTICAL_DRAG_GAIN,
            ),
        }
    }

    pub fn feed(&mut self, frame: &TouchFrame, cfg: &TouchpadConfig) -> Option<GestureUpdate> {
        if !cfg.enabled {
            let was_dragging = matches!(self.phase, TrackerPhase::Dragging(_));
            self.reset();
            return was_dragging.then_some(GestureUpdate::Cancel);
        }

        if self.phase != TrackerPhase::Idle
            && self.prev_ms != 0
            && frame.timestamp_ms.saturating_sub(self.prev_ms) > STALE_PHASE_MS
        {
            self.reset();
            self.saw_four_plus = false;
        }

        let mut count = 0usize;
        let mut sum_x = 0.0f32;
        let mut sum_y = 0.0f32;
        for f in &frame.fingers {
            if f.tip_down && f.confident {
                count += 1;
                sum_x += f.x;
                sum_y += f.y;
            }
        }

        if count >= 4 {
            self.saw_four_plus = true;
        }

        if count != 3 {
            let ev = match self.phase {
                TrackerPhase::Dragging(_) if count >= 4 => Some(GestureUpdate::Cancel),
                TrackerPhase::Dragging(axis) => Some(GestureUpdate::End {
                    axis,
                    offset_screens: self.offset_screens,
                    velocity: self.velocity,
                }),
                TrackerPhase::Pending
                    if count < 3
                        && !self.saw_four_plus
                        && cfg.lookup_on_3f_tap =>
                {
                    let dt = frame.timestamp_ms.saturating_sub(self.since_ms);
                    let cd_ok = self.last_tap_ms == 0
                        || frame.timestamp_ms.saturating_sub(self.last_tap_ms) >= TAP_COOLDOWN_MS;
                    if dt <= TAP_MAX_MS && self.max_travel < TAP_MAX_TRAVEL && cd_ok {
                        self.last_tap_ms = frame.timestamp_ms;
                        Some(GestureUpdate::ThreeFingerTap)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if count == 0 {
                self.saw_four_plus = false;
            }
            self.reset();
            return ev;
        }

        let cx = sum_x / 3.0;
        let cy = sum_y / 3.0;

        match self.phase {
            TrackerPhase::Idle => {
                // Keep frame-0 anchor so ultra-fast 45 ms flicks keep full travel & velocity.
                self.phase = TrackerPhase::Pending;
                self.since_ms = frame.timestamp_ms;
                self.anchor_x = cx;
                self.anchor_y = cy;
                self.prev_x = cx;
                self.prev_y = cy;
                self.prev_ms = frame.timestamp_ms;
                self.offset_screens = 0.0;
                self.velocity = 0.0;
                None
            }
            TrackerPhase::Pending => {
                let dx = cx - self.anchor_x;
                let dy = cy - self.anchor_y;
                let travel = dx.hypot(dy);
                if frame.timestamp_ms.saturating_sub(self.since_ms) <= SETTLE_REANCHOR_MS
                    && travel > SETTLE_JUMP_LIMIT
                {
                    // Absorb staggered 3-finger landing bounce only on huge initial jumps.
                    self.anchor_x = cx;
                    self.anchor_y = cy;
                    self.prev_x = cx;
                    self.prev_y = cy;
                    self.prev_ms = frame.timestamp_ms;
                    self.max_travel = 0.0;
                    return None;
                }
                self.max_travel = self.max_travel.max(travel);
                let adx = dx.abs();
                let ady = dy.abs();
                if adx < DEADZONE && ady < DEADZONE {
                    return None;
                }
                let axis = if adx * HORIZ_BIAS_RATIO >= ady {
                    GestureAxis::Horizontal
                } else if dy < 0.0 {
                    GestureAxis::VerticalUp
                } else {
                    GestureAxis::VerticalDown
                };
                let (raw_off, step_delta) = self.axis_metric(axis, cx, cy);
                let dt_ms = frame.timestamp_ms.saturating_sub(self.prev_ms).max(1);
                let dt_sec = dt_ms as f32 / 1000.0;
                let inst_v = (step_delta / dt_sec).clamp(-VEL_CLAMP, VEL_CLAMP);
                // Smoothly subtract deadzone threshold from anchor so frame 0 glides from ~0.
                match axis {
                    GestureAxis::Horizontal => {
                        self.anchor_x += dx.signum() * (DEADZONE * 0.85);
                    }
                    GestureAxis::VerticalUp | GestureAxis::VerticalDown => {
                        self.anchor_y += dy.signum() * (DEADZONE * 0.85);
                    }
                }
                let (off, _) = self.axis_metric(axis, cx, cy);
                let _ = raw_off;
                self.offset_screens = off;
                self.velocity = inst_v;
                self.prev_x = cx;
                self.prev_y = cy;
                self.prev_ms = frame.timestamp_ms;
                self.phase = TrackerPhase::Dragging(axis);
                Some(GestureUpdate::Start {
                    axis,
                    offset_screens: self.offset_screens,
                    velocity: self.velocity,
                })
            }
            TrackerPhase::Dragging(axis) => {
                let (off, step_delta) = self.axis_metric(axis, cx, cy);
                let dt_ms = frame.timestamp_ms.saturating_sub(self.prev_ms);
                if dt_ms > 0 {
                    let dt_sec = dt_ms as f32 / 1000.0;
                    let inst_v = (step_delta / dt_sec).clamp(-VEL_CLAMP, VEL_CLAMP);
                    self.velocity = self.velocity * (1.0 - VEL_EMA_ALPHA) + inst_v * VEL_EMA_ALPHA;
                    self.prev_x = cx;
                    self.prev_y = cy;
                    self.prev_ms = frame.timestamp_ms;
                }
                self.offset_screens = off;
                Some(GestureUpdate::Move {
                    axis,
                    offset_screens: self.offset_screens,
                    velocity: self.velocity,
                })
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct FingerSlot {
    link_col: u16,
    report_id: u8,
    x_min: f32,
    x_span: f32,
    y_min: f32,
    y_span: f32,
}

struct DeviceInfo {
    preparsed: Vec<u8>,
    slots: Vec<FingerSlot>,
    has_confidence: bool,
}

impl DeviceInfo {
    fn from_raw_device(hdevice: HANDLE) -> Option<Self> {
        unsafe {
            let mut size: u32 = 0;
            let rc = GetRawInputDeviceInfoW(hdevice, RIDI_PREPARSEDDATA, None, &mut size);
            if rc != 0 || size == 0 || size > 65_536 {
                return None;
            }
            let mut preparsed = vec![0u8; size as usize];
            let got = GetRawInputDeviceInfoW(
                hdevice,
                RIDI_PREPARSEDDATA,
                Some(preparsed.as_mut_ptr() as *mut _),
                &mut size,
            );
            if got == u32::MAX || got == 0 {
                return None;
            }

            let pp = PHIDP_PREPARSED_DATA(preparsed.as_mut_ptr() as isize);
            let mut caps = HIDP_CAPS::default();
            if HidP_GetCaps(pp, &mut caps).is_err() {
                return None;
            }
            if caps.UsagePage != HID_PAGE_DIGITIZER || caps.Usage != HID_USAGE_TOUCHPAD {
                return None;
            }

            let mut vlen = caps.NumberInputValueCaps;
            if vlen == 0 {
                return None;
            }
            let mut vcaps = vec![HIDP_VALUE_CAPS::default(); vlen as usize];
            if HidP_GetValueCaps(HidP_Input, vcaps.as_mut_ptr(), &mut vlen, pp).is_err() {
                return None;
            }

            let mut by_col: HashMap<u16, (u8, Option<(f32, f32)>, Option<(f32, f32)>)> =
                HashMap::new();

            for vc in vcaps.iter().take(vlen as usize) {
                if vc.LinkCollection == 0 {
                    continue;
                }
                let umin = vc.Anonymous.Range.UsageMin;
                let entry = by_col
                    .entry(vc.LinkCollection)
                    .or_insert((vc.ReportID, None, None));
                if vc.UsagePage == HID_PAGE_GENERIC_DESKTOP && umin == HID_USAGE_X {
                    let span = (vc.LogicalMax - vc.LogicalMin).max(1) as f32;
                    entry.1 = Some((vc.LogicalMin as f32, span));
                } else if vc.UsagePage == HID_PAGE_GENERIC_DESKTOP && umin == HID_USAGE_Y {
                    let span = (vc.LogicalMax - vc.LogicalMin).max(1) as f32;
                    entry.2 = Some((vc.LogicalMin as f32, span));
                }
            }

            let mut slots: Vec<FingerSlot> = by_col
                .into_iter()
                .filter_map(|(link_col, (report_id, x_opt, y_opt))| {
                    let (x_min, x_span) = x_opt?;
                    let (y_min, y_span) = y_opt?;
                    Some(FingerSlot {
                        link_col,
                        report_id,
                        x_min,
                        x_span,
                        y_min,
                        y_span,
                    })
                })
                .collect();
            slots.sort_by_key(|s| s.link_col);

            let mut has_confidence = false;
            let mut blen = caps.NumberInputButtonCaps;
            if blen > 0 {
                let mut bcaps = vec![HIDP_BUTTON_CAPS::default(); blen as usize];
                if HidP_GetButtonCaps(HidP_Input, bcaps.as_mut_ptr(), &mut blen, pp).is_ok() {
                    for bc in bcaps.iter().take(blen as usize) {
                        if bc.UsagePage == HID_PAGE_DIGITIZER {
                            let umin = bc.Anonymous.Range.UsageMin;
                            let umax = bc.Anonymous.Range.UsageMax;
                            if umin <= HID_USAGE_CONFIDENCE && HID_USAGE_CONFIDENCE <= umax {
                                has_confidence = true;
                            }
                        }
                    }
                }
            }

            if slots.is_empty() {
                return None;
            }
            Some(Self {
                preparsed,
                slots,
                has_confidence,
            })
        }
    }

    /// Always inspects every parallel finger slot (`LinkCol 1..5`) so shifting contacts
    /// are never dropped by an early `ContactCount` cutoff.
    fn parse_report(&mut self, report: &mut [u8], timestamp_ms: u64) -> Option<TouchFrame> {
        if report.is_empty() {
            return None;
        }
        let report_id = report[0];
        let pp = PHIDP_PREPARSED_DATA(self.preparsed.as_mut_ptr() as isize);

        let mut fingers = Vec::with_capacity(self.slots.len());
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.report_id != 0 && slot.report_id != report_id {
                continue;
            }
            unsafe {
                let mut usages = [0u16; 8];
                let mut usage_len = usages.len() as u32;
                let got_btns = HidP_GetUsages(
                    HidP_Input,
                    HID_PAGE_DIGITIZER,
                    slot.link_col,
                    usages.as_mut_ptr(),
                    &mut usage_len,
                    pp,
                    report,
                )
                .is_ok();
                let mut tip_down = false;
                let mut saw_conf = false;
                if got_btns {
                    let active = &usages[..(usage_len as usize).min(usages.len())];
                    tip_down = active.contains(&HID_USAGE_TIP_SWITCH);
                    saw_conf = active.contains(&HID_USAGE_CONFIDENCE);
                }
                if !tip_down {
                    continue;
                }
                let confident = if self.has_confidence { saw_conf } else { true };

                let mut id: u32 = idx as u32;
                let _ = HidP_GetUsageValue(
                    HidP_Input,
                    HID_PAGE_DIGITIZER,
                    slot.link_col,
                    HID_USAGE_CONTACT_ID,
                    &mut id,
                    pp,
                    report,
                );
                let mut rx: u32 = 0;
                let mut ry: u32 = 0;
                if HidP_GetUsageValue(
                    HidP_Input,
                    HID_PAGE_GENERIC_DESKTOP,
                    slot.link_col,
                    HID_USAGE_X,
                    &mut rx,
                    pp,
                    report,
                )
                .is_err()
                    || HidP_GetUsageValue(
                        HidP_Input,
                        HID_PAGE_GENERIC_DESKTOP,
                        slot.link_col,
                        HID_USAGE_Y,
                        &mut ry,
                        pp,
                        report,
                    )
                    .is_err()
                {
                    continue;
                }

                let x = ((rx as f32 - slot.x_min) / slot.x_span).clamp(0.0, 1.0);
                let y = ((ry as f32 - slot.y_min) / slot.y_span).clamp(0.0, 1.0);
                fingers.push(FingerContact {
                    id,
                    x,
                    y,
                    tip_down,
                    confident,
                });
            }
        }

        Some(TouchFrame {
            fingers,
            timestamp_ms,
        })
    }
}

fn now_ms() -> u64 {
    static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();
    MONO_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Registers background Precision Touchpad Raw Input (`0x0D / 0x05`) for `hwnd`
/// including device arrival/removal notifications so I2C resets self-heal.
pub fn register_touchpad_raw_input(hwnd: HWND) -> bool {
    let rid = [RAWINPUTDEVICE {
        usUsagePage: HID_PAGE_DIGITIZER,
        usUsage: HID_USAGE_TOUCHPAD,
        dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
        hwndTarget: hwnd,
    }];
    unsafe { RegisterRawInputDevices(&rid, size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

/// Scroll-safe 2-finger pinch-to-zoom tracker for bridging Telegram Desktop's media viewer.
#[derive(Debug, Default)]
pub struct PinchTracker {
    active: bool,
    locked_pinch: bool,
    rejected_as_scroll: bool,
    ids: (u32, u32),
    anchor_dist: f32,
    last_emit_dist: f32,
    anchor_mx: f32,
    anchor_my: f32,
    prev_ms: u64,
}

impl PinchTracker {
    pub fn reset(&mut self) {
        self.active = false;
        self.locked_pinch = false;
        self.rejected_as_scroll = false;
        self.ids = (0, 0);
        self.anchor_dist = 0.0;
        self.last_emit_dist = 0.0;
        self.anchor_mx = 0.0;
        self.anchor_my = 0.0;
        self.prev_ms = 0;
    }

    pub fn feed(&mut self, frame: &TouchFrame, cfg: &TouchpadConfig) -> Option<GestureUpdate> {
        if !cfg.enabled {
            self.reset();
            return None;
        }
        if self.active
            && self.prev_ms != 0
            && frame.timestamp_ms.saturating_sub(self.prev_ms) > STALE_PHASE_MS
        {
            self.reset();
        }

        let mut pair: [Option<FingerContact>; 2] = [None, None];
        let mut count = 0usize;
        for &f in &frame.fingers {
            if f.tip_down && f.confident {
                if count < 2 {
                    pair[count] = Some(f);
                }
                count += 1;
            }
        }
        if count != 2 {
            self.reset();
            return None;
        }
        let (Some(f0), Some(f1)) = (pair[0], pair[1]) else {
            self.reset();
            return None;
        };
        let (a, b) = if f0.id <= f1.id { (f0, f1) } else { (f1, f0) };
        let dist = (a.x - b.x).hypot(a.y - b.y);
        let mx = (a.x + b.x) * 0.5;
        let my = (a.y + b.y) * 0.5;

        if !self.active || self.ids != (a.id, b.id) {
            self.active = true;
            self.locked_pinch = false;
            self.rejected_as_scroll = false;
            self.ids = (a.id, b.id);
            self.anchor_dist = dist;
            self.last_emit_dist = dist;
            self.anchor_mx = mx;
            self.anchor_my = my;
            self.prev_ms = frame.timestamp_ms;
            return None;
        }

        self.prev_ms = frame.timestamp_ms;
        if self.rejected_as_scroll {
            return None;
        }

        if !self.locked_pinch {
            let total_dd = dist - self.anchor_dist;
            let total_dm = (mx - self.anchor_mx).hypot(my - self.anchor_my);
            if total_dm >= SCROLL_REJECT_TRAVEL && total_dd.abs() < total_dm * SCROLL_REJECT_RATIO {
                self.rejected_as_scroll = true;
                return None;
            }
            if total_dd.abs() >= PINCH_DEADZONE && total_dd.abs() >= total_dm * PINCH_DOMINANCE_RATIO
            {
                self.locked_pinch = true;
                self.last_emit_dist = self.anchor_dist + total_dd.signum() * (PINCH_DEADZONE * 0.45);
            } else {
                return None;
            }
        }

        let mut steps = 0i32;
        while dist - self.last_emit_dist >= PINCH_STEP {
            steps += 1;
            self.last_emit_dist += PINCH_STEP;
        }
        while dist - self.last_emit_dist <= -PINCH_STEP {
            steps -= 1;
            self.last_emit_dist -= PINCH_STEP;
        }
        (steps != 0).then_some(GestureUpdate::PinchZoom { steps })
    }
}

/// Stateful Win32 Raw Input HID engine returning continuous 1:1 `GestureUpdate` events.
#[derive(Default)]
pub struct TouchpadEngine {
    devices: HashMap<isize, DeviceInfo>,
    tracker: GestureTracker,
    pinch: PinchTracker,
    raw_buf: Vec<u8>,
    logged_attach: bool,
}

impl TouchpadEngine {
    /// Clears cached HID descriptors and gesture state after device/power/display changes.
    pub fn reset_for_device_change(&mut self) {
        self.devices.clear();
        self.tracker.reset();
        self.tracker.saw_four_plus = false;
        self.pinch.reset();
        self.logged_attach = false;
    }
    pub fn process_wm_input(
        &mut self,
        lparam: LPARAM,
        cfg: &TouchpadConfig,
    ) -> (Vec<GestureUpdate>, Option<String>) {
        if !cfg.enabled {
            let ev = self.tracker.feed(
                &TouchFrame {
                    fingers: vec![],
                    timestamp_ms: now_ms(),
                },
                cfg,
            );
            return (ev.into_iter().collect(), None);
        }

        let mut events = Vec::new();
        let mut attach_msg = None;
        let hraw = HRAWINPUT(lparam.0 as *mut _);
        unsafe {
            let mut size: u32 = 0;
            let hdr_sz = size_of::<RAWINPUTHEADER>() as u32;
            if GetRawInputData(hraw, RID_INPUT, None, &mut size, hdr_sz) != 0
                || size < hdr_sz
                || size > 65_536
            {
                return (events, attach_msg);
            }
            if self.raw_buf.len() < size as usize {
                self.raw_buf.resize(size as usize, 0);
            }
            let copied = GetRawInputData(
                hraw,
                RID_INPUT,
                Some(self.raw_buf.as_mut_ptr() as *mut _),
                &mut size,
                hdr_sz,
            );
            if copied == u32::MAX || copied < hdr_sz {
                return (events, attach_msg);
            }

            let raw = &*(self.raw_buf.as_ptr() as *const RAWINPUT);
            if raw.header.dwType != 2 {
                // RIM_TYPEHID
                return (events, attach_msg);
            }
            let hdev_key = raw.header.hDevice.0 as isize;
            if !self.devices.contains_key(&hdev_key) {
                let Some(fresh) = DeviceInfo::from_raw_device(raw.header.hDevice) else {
                    // Do not cache transient HID lookup failures permanently.
                    return (events, attach_msg);
                };
                self.devices.insert(hdev_key, fresh);
            }
            let Some(info) = self.devices.get_mut(&hdev_key) else {
                return (events, attach_msg);
            };
            if !self.logged_attach {
                self.logged_attach = true;
                attach_msg = Some(format!(
                    "touchpad: attached PTP slots={} has_confidence={}",
                    info.slots.len(),
                    info.has_confidence
                ));
            }

            let dw_size_hid = raw.data.hid.dwSizeHid as usize;
            let dw_count = raw.data.hid.dwCount as usize;
            if dw_size_hid == 0 || dw_count == 0 {
                return (events, attach_msg);
            }
            let data_offset = hdr_sz as usize + 8; // dwSizeHid (4) + dwCount (4)
            let total_bytes = dw_size_hid.saturating_mul(dw_count);
            if data_offset + total_bytes > copied as usize {
                return (events, attach_msg);
            }

            let ts = now_ms();
            for i in 0..dw_count {
                let start = data_offset + i * dw_size_hid;
                let end = start + dw_size_hid;
                let mut report = self.raw_buf[start..end].to_vec();
                if let Some(frame) = info.parse_report(&mut report, ts) {
                    if let Some(ev) = self.tracker.feed(&frame, cfg) {
                        self.pinch.reset();
                        events.push(ev);
                    } else if let Some(pev) = self.pinch.feed(&frame, cfg) {
                        events.push(pev);
                    }
                }
            }
        }
        (events, attach_msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ts: u64, pts: &[(f32, f32, bool)]) -> TouchFrame {
        TouchFrame {
            timestamp_ms: ts,
            fingers: pts
                .iter()
                .enumerate()
                .map(|(i, &(x, y, conf))| FingerContact {
                    id: i as u32,
                    x,
                    y,
                    tip_down: true,
                    confident: conf,
                })
                .collect(),
        }
    }

    #[test]
    fn continuous_start_move_end_tracks_one_to_one_with_velocity() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        assert_eq!(tr.feed(&frame(0, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        // Move left past deadzone -> Start Horizontal with negative offset & velocity
        match tr.feed(&frame(20, &[(0.47, 0.5, true), (0.52, 0.5, true), (0.57, 0.5, true)]), &cfg) {
            Some(GestureUpdate::Start { axis, offset_screens, velocity }) => {
                assert_eq!(axis, GestureAxis::Horizontal);
                assert!(offset_screens < 0.0);
                assert!(velocity < 0.0);
            }
            other => panic!("expected Horizontal Start, got {other:?}"),
        }
        // Reverse right mid-swipe (peek & pull back)
        match tr.feed(&frame(40, &[(0.52, 0.5, true), (0.57, 0.5, true), (0.62, 0.5, true)]), &cfg) {
            Some(GestureUpdate::Move { axis, offset_screens, velocity }) => {
                assert_eq!(axis, GestureAxis::Horizontal);
                assert!(offset_screens > 0.0);
                assert!(velocity > 0.0);
            }
            other => panic!("expected Horizontal Move, got {other:?}"),
        }
        // Lift fingers -> End
        match tr.feed(&frame(60, &[]), &cfg) {
            Some(GestureUpdate::End { axis, .. }) => assert_eq!(axis, GestureAxis::Horizontal),
            other => panic!("expected Horizontal End, got {other:?}"),
        }
    }

    #[test]
    fn vertical_up_and_down_emit_positive_progress() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        // Swipe UP (Mission Control)
        assert_eq!(tr.feed(&frame(0, &[(0.5, 0.7, true), (0.55, 0.7, true), (0.6, 0.7, true)]), &cfg), None);
        match tr.feed(&frame(20, &[(0.5, 0.65, true), (0.55, 0.65, true), (0.6, 0.65, true)]), &cfg) {
            Some(GestureUpdate::Start { axis, offset_screens, velocity }) => {
                assert_eq!(axis, GestureAxis::VerticalUp);
                assert!(offset_screens > 0.0);
                assert!(velocity > 0.0);
            }
            other => panic!("expected VerticalUp Start, got {other:?}"),
        }
        assert!(matches!(
            tr.feed(&frame(45, &[]), &cfg),
            Some(GestureUpdate::End { axis: GestureAxis::VerticalUp, .. })
        ));

        // Swipe DOWN (App Exposé / Collapse)
        assert_eq!(tr.feed(&frame(100, &[(0.5, 0.3, true), (0.55, 0.3, true), (0.6, 0.3, true)]), &cfg), None);
        match tr.feed(&frame(120, &[(0.5, 0.36, true), (0.55, 0.36, true), (0.6, 0.36, true)]), &cfg) {
            Some(GestureUpdate::Start { axis, offset_screens, velocity }) => {
                assert_eq!(axis, GestureAxis::VerticalDown);
                assert!(offset_screens > 0.0);
                assert!(velocity > 0.0);
            }
            other => panic!("expected VerticalDown Start, got {other:?}"),
        }
        assert!(matches!(
            tr.feed(&frame(145, &[]), &cfg),
            Some(GestureUpdate::End { axis: GestureAxis::VerticalDown, .. })
        ));
    }

    #[test]
    fn fast_45ms_flick_and_35deg_arc_stay_horizontal() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        // Fast 45 ms flick with slight 35° curved wrist arc (dy/dx ≈ 0.7)
        assert_eq!(tr.feed(&frame(0, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        let start = tr.feed(&frame(20, &[(0.46, 0.472, true), (0.51, 0.472, true), (0.56, 0.472, true)]), &cfg);
        assert!(matches!(
            start,
            Some(GestureUpdate::Start { axis: GestureAxis::Horizontal, velocity, .. }) if velocity < -1.0
        ));
        let end = tr.feed(&frame(45, &[]), &cfg);
        assert!(matches!(
            end,
            Some(GestureUpdate::End { axis: GestureAxis::Horizontal, velocity, .. }) if velocity < -1.0
        ));
    }

    #[test]
    fn ignores_two_fingers_and_palm_contacts() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        // 2 fingers
        assert_eq!(tr.feed(&frame(0, &[(0.5, 0.5, true), (0.55, 0.5, true)]), &cfg), None);
        assert_eq!(tr.feed(&frame(40, &[(0.2, 0.5, true), (0.25, 0.5, true)]), &cfg), None);
        // 3 fingers with 1 palm (confident=false)
        assert_eq!(tr.feed(&frame(50, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, false)]), &cfg), None);
        assert_eq!(tr.feed(&frame(90, &[(0.2, 0.5, true), (0.25, 0.5, true), (0.3, 0.5, false)]), &cfg), None);
    }

    #[test]
    fn pinch_spread_and_pinch_in_emit_zoom_steps() {
        let cfg = TouchpadConfig::default();
        let mut pt = PinchTracker::default();
        assert_eq!(pt.feed(&frame(0, &[(0.45, 0.5, true), (0.55, 0.5, true)]), &cfg), None);
        // Spread apart (0.10 -> 0.16, dd = +0.06, midpoint unchanged)
        match pt.feed(&frame(20, &[(0.42, 0.5, true), (0.58, 0.5, true)]), &cfg) {
            Some(GestureUpdate::PinchZoom { steps }) => assert!(steps >= 1, "expected zoom in, got {steps}"),
            other => panic!("expected PinchZoom +, got {other:?}"),
        }
        // Pinch closer together (0.16 -> 0.08, dd = -0.08)
        match pt.feed(&frame(40, &[(0.46, 0.5, true), (0.54, 0.5, true)]), &cfg) {
            Some(GestureUpdate::PinchZoom { steps }) => assert!(steps <= -1, "expected zoom out, got {steps}"),
            other => panic!("expected PinchZoom -, got {other:?}"),
        }
    }

    #[test]
    fn two_finger_scroll_never_triggers_pinch_zoom() {
        let cfg = TouchpadConfig::default();
        let mut pt = PinchTracker::default();
        assert_eq!(pt.feed(&frame(0, &[(0.48, 0.30, true), (0.52, 0.30, true)]), &cfg), None);
        // Parallel vertical scroll with slight finger jitter
        assert_eq!(pt.feed(&frame(20, &[(0.478, 0.38, true), (0.524, 0.38, true)]), &cfg), None);
        // Even if distance changes later during the same scroll, it stays locked out
        assert_eq!(pt.feed(&frame(40, &[(0.42, 0.48, true), (0.58, 0.48, true)]), &cfg), None);
    }

    #[test]
    fn three_finger_touch_resets_pinch_tracker() {
        let cfg = TouchpadConfig::default();
        let mut pt = PinchTracker::default();
        assert_eq!(pt.feed(&frame(0, &[(0.45, 0.5, true), (0.55, 0.5, true)]), &cfg), None);
        assert!(matches!(
            pt.feed(&frame(20, &[(0.41, 0.5, true), (0.59, 0.5, true)]), &cfg),
            Some(GestureUpdate::PinchZoom { steps }) if steps >= 1
        ));
        // 3rd finger resets pinch state completely
        assert_eq!(pt.feed(&frame(35, &[(0.41, 0.5, true), (0.50, 0.5, true), (0.59, 0.5, true)]), &cfg), None);
        // Next 2-finger frame starts fresh anchor instead of jumping from old distance
        assert_eq!(pt.feed(&frame(55, &[(0.46, 0.5, true), (0.54, 0.5, true)]), &cfg), None);
    }

    #[test]
    fn four_finger_touch_cancels_active_drag() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        tr.feed(&frame(0, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg);
        assert!(matches!(
            tr.feed(&frame(20, &[(0.46, 0.5, true), (0.51, 0.5, true), (0.56, 0.5, true)]), &cfg),
            Some(GestureUpdate::Start { axis: GestureAxis::Horizontal, .. })
        ));
        assert_eq!(
            tr.feed(&frame(40, &[(0.46, 0.5, true), (0.51, 0.5, true), (0.56, 0.5, true), (0.61, 0.5, true)]), &cfg),
            Some(GestureUpdate::Cancel)
        );
    }

    #[test]
    fn deadzone_exit_starts_smoothly_without_jump() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        assert_eq!(
            tr.feed(&frame(0, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg),
            None
        );
        // Barely cross DEADZONE (0.022) with dx = -0.023
        let start_off = match tr.feed(
            &frame(20, &[(0.477, 0.5, true), (0.527, 0.5, true), (0.577, 0.5, true)]),
            &cfg,
        ) {
            Some(GestureUpdate::Start { axis, offset_screens, velocity }) => {
                assert_eq!(axis, GestureAxis::Horizontal);
                assert!(offset_screens < 0.0, "direction should remain negative");
                assert!(
                    offset_screens.abs() < 0.015,
                    "deadzone exit jumped too far: {offset_screens}"
                );
                assert!(velocity < 0.0);
                offset_screens
            }
            other => panic!("expected Horizontal Start, got {other:?}"),
        };
        // Next frame continues smoothly further negative
        match tr.feed(
            &frame(36, &[(0.467, 0.5, true), (0.517, 0.5, true), (0.567, 0.5, true)]),
            &cfg,
        ) {
            Some(GestureUpdate::Move { axis, offset_screens, .. }) => {
                assert_eq!(axis, GestureAxis::Horizontal);
                assert!(offset_screens < start_off);
            }
            other => panic!("expected Horizontal Move, got {other:?}"),
        }
    }

    #[test]
    fn fifty_cycle_stress_test_remains_clean() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        let mut ts = 0u64;
        for i in 0..50 {
            let dir = if i % 3 == 0 {
                (0.05, 0.0)
            } else if i % 3 == 1 {
                (0.0, -0.05)
            } else {
                (0.0, 0.05)
            };
            assert_eq!(tr.feed(&frame(ts, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
            ts += 16;
            assert!(matches!(
                tr.feed(&frame(ts, &[(0.5 + dir.0, 0.5 + dir.1, true), (0.55 + dir.0, 0.5 + dir.1, true), (0.6 + dir.0, 0.5 + dir.1, true)]), &cfg),
                Some(GestureUpdate::Start { .. })
            ));
            ts += 16;
            assert!(matches!(
                tr.feed(&frame(ts, &[(0.5 + dir.0 * 2.0, 0.5 + dir.1 * 2.0, true), (0.55 + dir.0 * 2.0, 0.5 + dir.1 * 2.0, true), (0.6 + dir.0 * 2.0, 0.5 + dir.1 * 2.0, true)]), &cfg),
                Some(GestureUpdate::Move { .. })
            ));
            ts += 16;
            assert!(matches!(tr.feed(&frame(ts, &[]), &cfg), Some(GestureUpdate::End { .. })));
            ts += 30;
        }
    }

    #[test]
    fn three_finger_tap_emits_and_respects_cooldown() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        // Quick 3 -> 2 -> 1 -> 0 tap (80 ms total, < 0.020 travel)
        assert_eq!(tr.feed(&frame(100, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        assert_eq!(tr.feed(&frame(150, &[(0.502, 0.501, true), (0.552, 0.501, true), (0.602, 0.501, true)]), &cfg), None);
        assert_eq!(
            tr.feed(&frame(180, &[(0.502, 0.501, true), (0.552, 0.501, true)]), &cfg),
            Some(GestureUpdate::ThreeFingerTap)
        );
        assert_eq!(tr.feed(&frame(195, &[(0.502, 0.501, true)]), &cfg), None);
        assert_eq!(tr.feed(&frame(210, &[]), &cfg), None);

        // Second tap within cooldown (200 ms later) is suppressed
        assert_eq!(tr.feed(&frame(310, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        assert_eq!(tr.feed(&frame(360, &[]), &cfg), None);

        // Third tap after cooldown (>= 350 ms after 180) emits again
        assert_eq!(tr.feed(&frame(560, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        assert_eq!(
            tr.feed(&frame(620, &[]), &cfg),
            Some(GestureUpdate::ThreeFingerTap)
        );
    }

    #[test]
    fn slow_hold_or_4f_release_does_not_tap() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        // Slow hold (> 240 ms) does not tap
        assert_eq!(tr.feed(&frame(100, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg), None);
        assert_eq!(tr.feed(&frame(400, &[]), &cfg), None);

        // 4 -> 3 -> 2 -> 0 release does not emit a false 3-finger tap
        assert_eq!(
            tr.feed(
                &frame(500, &[(0.4, 0.5, true), (0.45, 0.5, true), (0.5, 0.5, true), (0.55, 0.5, true)]),
                &cfg
            ),
            None
        );
        assert_eq!(
            tr.feed(&frame(530, &[(0.4, 0.5, true), (0.45, 0.5, true), (0.5, 0.5, true)]), &cfg),
            None
        );
        assert_eq!(
            tr.feed(&frame(560, &[(0.4, 0.5, true), (0.45, 0.5, true)]), &cfg),
            None
        );
        assert_eq!(tr.feed(&frame(590, &[]), &cfg), None);

        // Disabled config never emits
        let mut disabled = TouchpadConfig::default();
        disabled.lookup_on_3f_tap = false;
        assert_eq!(tr.feed(&frame(1000, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &disabled), None);
        assert_eq!(tr.feed(&frame(1080, &[]), &disabled), None);
    }

    #[test]
    fn stale_dragging_phase_recovers_after_dropped_lift_gap() {
        let cfg = TouchpadConfig::default();
        let mut tr = GestureTracker::default();
        assert_eq!(
            tr.feed(&frame(100, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg),
            None
        );
        assert!(matches!(
            tr.feed(&frame(120, &[(0.46, 0.5, true), (0.51, 0.5, true), (0.56, 0.5, true)]), &cfg),
            Some(GestureUpdate::Start { axis: GestureAxis::Horizontal, .. })
        ));
        // Simulate dropped lift (e.g. UIPI blocked WM_INPUT during Admin focus), then fresh touch 780 ms later
        assert_eq!(
            tr.feed(&frame(900, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg),
            None
        );
        assert!(matches!(
            tr.feed(&frame(920, &[(0.46, 0.5, true), (0.51, 0.5, true), (0.56, 0.5, true)]), &cfg),
            Some(GestureUpdate::Start { axis: GestureAxis::Horizontal, .. })
        ));
    }

    #[test]
    fn monotonic_now_ms_is_non_decreasing() {
        let t1 = now_ms();
        let t2 = now_ms();
        assert!(t1 > 0);
        assert!(t2 >= t1);
    }

    #[test]
    fn reset_for_device_change_clears_tracker_and_attach_state() {
        let cfg = TouchpadConfig::default();
        let mut engine = TouchpadEngine::default();
        engine.logged_attach = true;
        engine
            .tracker
            .feed(&frame(10, &[(0.5, 0.5, true), (0.55, 0.5, true), (0.6, 0.5, true)]), &cfg);
        assert!(matches!(
            engine
                .tracker
                .feed(&frame(25, &[(0.46, 0.5, true), (0.51, 0.5, true), (0.56, 0.5, true)]), &cfg),
            Some(GestureUpdate::Start { axis: GestureAxis::Horizontal, .. })
        ));
        engine.reset_for_device_change();
        assert!(!engine.logged_attach);
        assert!(engine.devices.is_empty());
        assert_eq!(engine.tracker.phase, TrackerPhase::Idle);
        assert!(!engine.tracker.saw_four_plus);
    }
}

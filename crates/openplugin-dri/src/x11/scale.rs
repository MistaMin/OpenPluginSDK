//! Where the view's scale (device pixels per point) comes from. The first
//! source with a valid value wins:
//!
//! 1. `OPENPLUGIN_EDITOR_SCALE`, for a user whose system gives a wrong one;
//! 2. the host ([`EditorView::set_scale`]), but not a 1 from a host that never
//!    gave another scale ([`from_host`]);
//! 3. `Xft.dpi` in the root window's `RESOURCE_MANAGER`, over 96;
//! 4. XSETTINGS, the larger of `Xft/DPI` over 96 and `Gdk/WindowScalingFactor`:
//!    a desktop that sets both has the factor in the DPI already, so they are
//!    never multiplied;
//! 5. `GDK_SCALE`;
//! 6. 1.
//!
//! A value below 0.5 or above 8, or one that is not a number, is no value: the
//! next source is asked. The rest is brought into 1 to 3, as on macOS.

use super::{device, AtomEnum, EditorView, RustConnection, Window};
use std::sync::atomic::{AtomicBool, Ordering};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;

const OVERRIDE: &str = "OPENPLUGIN_EDITOR_SCALE";

fn valid(scale: f32) -> Option<f32> {
    (0.5..=8.0).contains(&scale).then(|| scale.clamp(1.0, 3.0))
}

/// The host has given a scale other than 1, to any view of this process.
static HOST_KNOWS: AtomicBool = AtomicBool::new(false);

/// The host's scale, when it counts. A host that has only ever said 1 may not
/// know better: REAPER says 1 on a desktop that sets nothing but `Xft.dpi`,
/// which it does not read. For the strict order, host first, drop the filter.
fn from_host(scale: f32, knows: bool) -> Option<f32> {
    valid(scale).filter(|_| knows || scale != 1.0)
}

fn from_env(name: &str) -> Option<f32> {
    valid(std::env::var(name).ok()?.trim().parse().ok()?)
}

/// The scale `Xft.dpi` asks for in an X resource database, if it has one.
fn from_resources(resources: &[u8]) -> Option<f32> {
    let text = String::from_utf8_lossy(resources);
    let dpi: f32 = text.lines().find_map(|line| line.trim().strip_prefix("Xft.dpi:"))?.trim().parse().ok()?;
    valid(dpi / 96.0)
}

/// The scale an XSETTINGS property asks for, if it does. `None` too for a
/// property that is cut short or not in the format: another client wrote it.
fn from_xsettings(data: &[u8]) -> Option<f32> {
    let msb = *data.first()? == 1;
    let card16 = |at: usize| {
        let b = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if msb { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let card32 = |at: usize| {
        let b = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if msb { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let mut scale: Option<f32> = None;
    let mut at = 12usize;
    for _ in 0..card32(8)? {
        // Type, a pad byte, the name's length, the name padded to 4, a serial, the value.
        let kind = *data.get(at)?;
        let length = usize::from(card16(at + 2)?);
        let name = data.get(at + 4..at + 4 + length)?;
        let value = at + 4 + length.next_multiple_of(4) + 4;
        let size = match kind {
            0 => 4,
            1 => (card32(value)? as usize).checked_next_multiple_of(4)?.checked_add(4)?,
            2 => 8,
            _ => return None,
        };
        at = value.checked_add(size)?;
        let asked = match (kind, name) {
            (0, b"Xft/DPI") => card32(value)? as i32 as f32 / 1024.0 / 96.0,
            (0, b"Gdk/WindowScalingFactor") => card32(value)? as i32 as f32,
            _ => continue,
        };
        if let Some(asked) = valid(asked) {
            scale = Some(scale.map_or(asked, |s| s.max(asked)));
        }
    }
    scale
}

fn resources(conn: &RustConnection, root: Window) -> Option<f32> {
    let reply = conn.get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 1 << 20).ok()?.reply().ok()?;
    from_resources(&reply.value)
}

fn xsettings(conn: &RustConnection, screen: usize) -> Option<f32> {
    // An atom nobody made yet is zero: then there is no settings daemon.
    let atom = |name: &str| conn.intern_atom(true, name.as_bytes()).ok()?.reply().ok().map(|r| r.atom).filter(|&a| a != 0);
    let owner = conn.get_selection_owner(atom(&format!("_XSETTINGS_S{screen}"))?).ok()?.reply().ok()?.owner;
    if owner == 0 {
        return None;
    }
    let settings = atom("_XSETTINGS_SETTINGS")?;
    let reply = conn.get_property(false, owner, settings, settings, 0, 1 << 20).ok()?.reply().ok()?;
    from_xsettings(&reply.value)
}

/// The scale of a view whose host gives none.
pub(super) fn of_display(conn: &RustConnection, root: Window, screen: usize) -> f32 {
    from_env(OVERRIDE)
        .or_else(|| resources(conn, root))
        .or_else(|| xsettings(conn, screen))
        .or_else(|| from_env("GDK_SCALE"))
        .unwrap_or(1.0)
}

/// Device pixels per point that a new [`EditorView`] will use until its host
/// gives a scale, or 1 when there is no X server. For a host that asks for
/// sizes in pixels before a view exists (a VST3 shell).
pub fn display_scale() -> f32 {
    let Ok((conn, screen)) = RustConnection::connect(None) else { return 1.0 };
    let Some(root) = conn.setup().roots.get(screen).map(|s| s.root) else { return 1.0 };
    of_display(&conn, root, screen)
}

/// The host gives `scale`: the scale a view takes then. `None` when it keeps
/// its own: the value is not usable, it is 1 and this host never gave another
/// scale, or the user has set `OPENPLUGIN_EDITOR_SCALE`.
pub fn host_scale(scale: f32) -> Option<f32> {
    let taken = from_host(scale, HOST_KNOWS.load(Ordering::Relaxed))?;
    HOST_KNOWS.store(true, Ordering::Relaxed);
    if from_env(OVERRIDE).is_some() { None } else { Some(taken) }
}

impl EditorView {
    /// Use the host's scale from now on (CLAP `set_scale`, VST3
    /// `setContentScaleFactor`); the window becomes `points x scale` pixels.
    /// False when the view keeps its own (see [`host_scale`]) or the editor is
    /// inside one of its calls.
    pub fn set_scale(&mut self, scale: f32) -> bool {
        let Some(scale) = host_scale(scale).filter(|_| !self.busy) else { return false };
        if scale != self.scale {
            // The field, the menu and the tooltip are drawn at the old scale.
            self.services_hide();
            self.scale = scale;
            self.full = true;
            self.set_window_size((device(self.size.0, scale), device(self.size.1, scale)));
            self.flush();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absurd_scales_are_no_scale() {
        for bad in [0.0, -0.0, -2.0, 0.1, 8.5, 1e30, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(valid(bad), None, "{bad}");
        }
        for (asked, used) in [(0.5, 1.0), (1.0, 1.0), (1.25, 1.25), (2.0, 2.0), (4.0, 3.0), (8.0, 3.0)] {
            assert_eq!(valid(asked), Some(used), "{asked}");
        }
    }

    #[test]
    fn a_host_that_only_says_one_is_not_heard() {
        assert_eq!(from_host(1.0, false), None);
        assert_eq!(from_host(1.0, true), Some(1.0));
        for knows in [false, true] {
            assert_eq!(from_host(2.0, knows), Some(2.0));
            assert_eq!(from_host(1.25, knows), Some(1.25));
            assert_eq!(from_host(0.0, knows), None);
            assert_eq!(from_host(f32::NAN, knows), None);
        }
    }

    #[test]
    fn scale_comes_from_xft_dpi() {
        assert_eq!(from_resources(b"Xcursor.size:\t24\nXft.dpi:\t192\n"), Some(2.0));
        assert_eq!(from_resources(b"Xft.dpi: 96"), Some(1.0));
        assert_eq!(from_resources(b"Xft.dpi: 48"), Some(1.0));
        assert_eq!(from_resources(b"Xft.dpi: 384"), Some(3.0));
        for bad in ["Xft.dpi: 0", "Xft.dpi: -192", "Xft.dpi: nan", "Xft.dpi: inf", "Xft.dpi: 9600", "Xft.dpi: lots", "Xft.antialias: 1"] {
            assert_eq!(from_resources(bad.as_bytes()), None, "{bad}");
        }
    }

    enum Value<'a> {
        Int(i32),
        Text(&'a str),
        Colour,
    }

    fn property(msb: bool, settings: &[(&str, Value)]) -> Vec<u8> {
        let c16 = |v: u16| if msb { v.to_be_bytes() } else { v.to_le_bytes() };
        let c32 = |v: u32| if msb { v.to_be_bytes() } else { v.to_le_bytes() };
        let mut out = vec![u8::from(msb), 0, 0, 0];
        out.extend(c32(7));
        out.extend(c32(settings.len() as u32));
        for (name, value) in settings {
            let kind = match value {
                Value::Int(_) => 0,
                Value::Text(_) => 1,
                Value::Colour => 2,
            };
            out.extend([kind, 0]);
            out.extend(c16(name.len() as u16));
            out.extend(name.bytes());
            out.resize(out.len().next_multiple_of(4), 0);
            out.extend(c32(1));
            match value {
                Value::Int(v) => out.extend(c32(*v as u32)),
                Value::Text(text) => {
                    out.extend(c32(text.len() as u32));
                    out.extend(text.bytes());
                    out.resize(out.len().next_multiple_of(4), 0);
                }
                Value::Colour => out.extend([0; 8]),
            }
        }
        out
    }

    #[test]
    fn scale_comes_from_xsettings() {
        use Value::*;
        let dpi = |scale: i32| Int(scale * 96 * 1024);
        for msb in [false, true] {
            let read = |settings: &[(&str, Value)]| from_xsettings(&property(msb, settings));
            assert_eq!(read(&[("Net/ThemeName", Text("Adwaita")), ("X/Colour", Colour), ("Xft/DPI", dpi(2))]), Some(2.0));
            assert_eq!(read(&[("Gdk/WindowScalingFactor", Int(2))]), Some(2.0));
            // GNOME at 200 %: the DPI has the factor in it.
            assert_eq!(read(&[("Gdk/WindowScalingFactor", Int(2)), ("Gdk/UnscaledDPI", dpi(1)), ("Xft/DPI", dpi(2))]), Some(2.0));
            assert_eq!(read(&[("Xft/DPI", dpi(1)), ("Gdk/WindowScalingFactor", Int(2))]), Some(2.0));
            // -1 is the format's own "not set".
            assert_eq!(read(&[("Xft/DPI", Int(-1)), ("Gdk/WindowScalingFactor", Int(0))]), None);
            assert_eq!(read(&[("Xft/DPI", Int(i32::MAX)), ("Gdk/WindowScalingFactor", Int(2))]), Some(2.0));
            assert_eq!(read(&[("Xft/DPI", Text("196608"))]), None);
            assert_eq!(read(&[]), None);
        }
    }

    #[test]
    fn a_damaged_xsettings_property_is_no_scale() {
        for msb in [false, true] {
            let whole = property(msb, &[("Net/ThemeName", Value::Text("Adwaita")), ("Xft/DPI", Value::Int(2 * 96 * 1024))]);
            for end in 0..whole.len() {
                assert_eq!(from_xsettings(&whole[..end]), None, "cut at {end}");
            }
            // Every byte turned over, one at a time: any answer, but no panic.
            for at in 0..whole.len() {
                let mut bad = whole.clone();
                bad[at] = !bad[at];
                let _ = from_xsettings(&bad);
            }
        }
    }
}

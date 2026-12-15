//! Server-enforced RBAC capability flags and role presets.
//!
//! Permissions are resolved on the server from per-guild Discord roles,
//! squadron roster membership (`clan_roster`), and per-user allow/deny
//! overrides. The client mirrors these flags to hide unavailable panels and
//! avoid sending disallowed captures or telemetry.

/// Atomic overlay capability flag aligned with `/api/overlay/v1/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Capability {
    Connect = 1 << 0,
    ViewScout = 1 << 1,
    ViewPositions = 1 << 2,
    ViewAllies = 1 << 3,
    ViewSetupHints = 1 << 4,
    SubmitTelemetry = 1 << 5,
    SubmitScoutImage = 1 << 6,
    ForceRescout = 1 << 7,
    ManageRoom = 1 << 8,
}

impl Capability {
    /// Parses the canonical `snake_case` capability string from `/me` or SSE.
    pub fn from_wire(name: &str) -> Option<Self> {
        match name {
            "connect" => Some(Self::Connect),
            "view_scout" => Some(Self::ViewScout),
            "view_positions" => Some(Self::ViewPositions),
            "view_allies" => Some(Self::ViewAllies),
            "view_setup_hints" => Some(Self::ViewSetupHints),
            "submit_telemetry" => Some(Self::SubmitTelemetry),
            "submit_scout_image" => Some(Self::SubmitScoutImage),
            "force_rescout" => Some(Self::ForceRescout),
            "manage_room" => Some(Self::ManageRoom),
            _ => None,
        }
    }

    /// Canonical wire name used in `/api/overlay/v1/*`.
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::ViewScout => "view_scout",
            Self::ViewPositions => "view_positions",
            Self::ViewAllies => "view_allies",
            Self::ViewSetupHints => "view_setup_hints",
            Self::SubmitTelemetry => "submit_telemetry",
            Self::SubmitScoutImage => "submit_scout_image",
            Self::ForceRescout => "force_rescout",
            Self::ManageRoom => "manage_room",
        }
    }
}

/// Built-in guild role presets matching server RBAC configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolePreset {
    Trial,
    Member,
    Commander,
}

impl RolePreset {
    /// Default capability bitmask for the preset.
    pub const fn permissions(self) -> Permissions {
        match self {
            Self::Trial => Permissions::from_bits(
                Capability::Connect as u32
                    | Capability::ViewAllies as u32
                    | Capability::SubmitTelemetry as u32
                    | Capability::SubmitScoutImage as u32,
            ),
            Self::Member => Permissions::from_bits(
                Capability::Connect as u32
                    | Capability::ViewScout as u32
                    | Capability::ViewAllies as u32
                    | Capability::SubmitTelemetry as u32
                    | Capability::SubmitScoutImage as u32,
            ),
            Self::Commander => Permissions::ALL,
        }
    }
}

/// Bitmask set of active overlay capabilities for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Permissions(u32);

impl Permissions {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(
        Capability::Connect as u32
            | Capability::ViewScout as u32
            | Capability::ViewPositions as u32
            | Capability::ViewAllies as u32
            | Capability::ViewSetupHints as u32
            | Capability::SubmitTelemetry as u32
            | Capability::SubmitScoutImage as u32
            | Capability::ForceRescout as u32
            | Capability::ManageRoom as u32,
    );

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, cap: Capability) -> bool {
        (self.0 & (cap as u32)) != 0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::ALL.0)
    }

    #[must_use]
    pub const fn without(self, denied: Self) -> Self {
        Self(self.0 & !denied.0)
    }

    /// Parses a list of wire capability strings, ignoring unknown future flags.
    pub fn from_wire_list<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut bits = 0_u32;
        for name in names {
            if let Some(cap) = Capability::from_wire(name) {
                bits |= cap as u32;
            }
        }
        Self::from_bits(bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_overrides_compose_cleanly() {
        let trial = RolePreset::Trial.permissions();
        assert!(trial.contains(Capability::Connect));
        assert!(trial.contains(Capability::SubmitScoutImage));
        assert!(!trial.contains(Capability::ViewScout));
        assert!(!trial.contains(Capability::ViewPositions));

        let member = RolePreset::Member.permissions();
        assert!(member.contains(Capability::ViewScout));
        assert!(!member.contains(Capability::ViewPositions));

        let restricted = RolePreset::Commander
            .permissions()
            .without(Permissions::from_bits(Capability::ManageRoom as u32));
        assert!(restricted.contains(Capability::ViewPositions));
        assert!(!restricted.contains(Capability::ManageRoom));
    }

    #[test]
    fn wire_list_ignores_unknown_future_capabilities() {
        let parsed = Permissions::from_wire_list(["connect", "view_scout", "future_flag_v2"]);
        assert!(parsed.contains(Capability::Connect));
        assert!(parsed.contains(Capability::ViewScout));
        assert!(!parsed.contains(Capability::ManageRoom));
    }
}

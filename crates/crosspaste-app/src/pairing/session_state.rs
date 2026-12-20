//! Port of Kotlin `PairingSessionState`: the legal transition graph of one pairing session.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PairingSessionState {
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
    Trusted,
    Rejected,
    Cancelled,
    Expired,
    Failed,
}

use PairingSessionState::*;

/// Failure/abort exits available from every non-terminal state.
pub const ABORT_STATES: [PairingSessionState; 4] = [Rejected, Cancelled, Expired, Failed];

impl PairingSessionState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Trusted | Rejected | Cancelled | Expired | Failed)
    }

    /// Legal next states. Terminal states are absorbing; `Trusted` is reachable only from
    /// `Committing`, so nothing skips PAKE, mutual confirmation, and the authenticated commit.
    pub fn successors(self) -> Vec<PairingSessionState> {
        let forward: &[PairingSessionState] = match self {
            IntentReceived => &[PinAvailable],
            PinAvailable => &[PakeNegotiating],
            PakeNegotiating => &[PinAvailable, PeerConfirmed],
            PeerConfirmed => &[Committing],
            Committing => &[Trusted],
            Trusted | Rejected | Cancelled | Expired | Failed => return Vec::new(),
        };
        [forward, &ABORT_STATES].concat()
    }

    /// Same-state (data-only) updates are legal for non-terminal states.
    pub fn can_transition_to(self, next: PairingSessionState) -> bool {
        if next == self {
            !self.is_terminal()
        } else {
            self.successors().contains(&next)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [PairingSessionState; 10] = [
        IntentReceived,
        PinAvailable,
        PakeNegotiating,
        PeerConfirmed,
        Committing,
        Trusted,
        Rejected,
        Cancelled,
        Expired,
        Failed,
    ];

    #[test]
    fn terminal_states_are_absorbing() {
        for state in ALL.into_iter().filter(|s| s.is_terminal()) {
            for next in ALL {
                assert!(!state.can_transition_to(next), "{state:?} -> {next:?}");
            }
        }
    }

    #[test]
    fn trusted_is_reachable_only_from_committing() {
        for state in ALL {
            assert_eq!(
                state.can_transition_to(Trusted),
                state == Committing,
                "{state:?}"
            );
        }
    }

    #[test]
    fn every_live_state_can_abort_and_update_in_place() {
        for state in ALL.into_iter().filter(|s| !s.is_terminal()) {
            assert!(state.can_transition_to(state));
            for abort in ABORT_STATES {
                assert!(state.can_transition_to(abort), "{state:?} -> {abort:?}");
            }
        }
    }

    #[test]
    fn forward_path_and_rotation() {
        assert!(IntentReceived.can_transition_to(PinAvailable));
        assert!(PinAvailable.can_transition_to(PakeNegotiating));
        assert!(PakeNegotiating.can_transition_to(PinAvailable));
        assert!(PakeNegotiating.can_transition_to(PeerConfirmed));
        assert!(PeerConfirmed.can_transition_to(Committing));
        assert!(!PinAvailable.can_transition_to(PeerConfirmed));
        assert!(!IntentReceived.can_transition_to(Committing));
    }
}

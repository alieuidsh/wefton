//! The per-turn worker token. A launch that gives its agent the worker channel mints one: 256
//! random bits handed to the agent in its environment and kept on the host only as a SHA-256
//! digest, bound to one agent, role and run. The token admits worker commands for that binding
//! until the turn ends; it never yields leader rights.

use std::sync::atomic::{AtomicBool, Ordering};

/// The environment entry that carries the token into the agent's space.
pub const TOKEN_ENV: &str = "WEFTON_TURN_TOKEN";
/// The environment entry that names the turn's worker channel.
pub const PIPE_ENV: &str = "WEFTON_WORKER_PIPE";

const TOKEN_BYTES: usize = 32;

/// What a token was minted for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnBinding {
    pub agent: String,
    pub role: String,
    pub run: String,
}

/// The host's record of one turn token: its digest and binding, never the token itself.
pub struct TurnGrant {
    digest: String,
    binding: TurnBinding,
    ended: AtomicBool,
}

impl std::fmt::Debug for TurnGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnGrant")
            .field("binding", &self.binding)
            .field("ended", &self.ended.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl TurnGrant {
    /// A fresh token (hex, handed to the agent) and the record the host keeps.
    pub fn mint(binding: TurnBinding) -> (String, Self) {
        let mut secret: [u8; TOKEN_BYTES] = rand::random();
        let token: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        secret.fill(0);
        let digest = wefton_foundation::sha256_hex(token.as_bytes());
        (
            token,
            Self {
                digest,
                binding,
                ended: AtomicBool::new(false),
            },
        )
    }

    /// The binding of a presented token, or the reason it is refused: `worker_token_expired`
    /// once the turn has ended, `worker_token_invalid` for any other token.
    pub fn check(&self, presented: &str) -> Result<&TurnBinding, &'static str> {
        if self.ended.load(Ordering::SeqCst) {
            return Err("worker_token_expired");
        }
        if presented.len() != TOKEN_BYTES * 2 {
            return Err("worker_token_invalid");
        }
        let digest = wefton_foundation::sha256_hex(presented.as_bytes());
        // Compared in full whatever the first difference, so timing says nothing about it.
        let differs = digest
            .bytes()
            .zip(self.digest.bytes())
            .fold(digest.len() ^ self.digest.len(), |acc, (a, b)| {
                acc | usize::from(a ^ b)
            });
        if differs != 0 {
            return Err("worker_token_invalid");
        }
        Ok(&self.binding)
    }

    /// The turn ended: the token admits nothing from now on.
    pub fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> TurnBinding {
        TurnBinding {
            agent: "agent-a".into(),
            role: "worker".into(),
            run: "run-1".into(),
        }
    }

    #[test]
    fn a_token_admits_only_its_own_binding_until_the_turn_ends() {
        let (token, grant) = TurnGrant::mint(binding());
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(grant.check(&token), Ok(&binding()));
        // Another turn's token, a changed token and a short one are refused alike.
        let (other, _) = TurnGrant::mint(binding());
        assert_ne!(other, token);
        assert_eq!(grant.check(&other), Err("worker_token_invalid"));
        let mut changed = token.clone();
        changed.replace_range(0..1, if token.starts_with('0') { "1" } else { "0" });
        assert_eq!(grant.check(&changed), Err("worker_token_invalid"));
        assert_eq!(grant.check(&token[..63]), Err("worker_token_invalid"));
        grant.end();
        assert_eq!(grant.check(&token), Err("worker_token_expired"));
    }

    #[test]
    fn the_host_record_never_shows_the_token() {
        let (token, grant) = TurnGrant::mint(binding());
        let shown = format!("{grant:?}");
        assert!(!shown.contains(&token), "{shown}");
        assert!(!grant.digest.contains(&token));
    }
}

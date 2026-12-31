//! The person's proof: a value that only `admit_person` mints.
//!
//! The type lives here (foundation) so both the minter (`wefton-cli`,
//! which reads the ambient evidence) and the store writers
//! (`wefton-projects`, which demand the proof at the write) can name
//! it without a forbidden layer edge. The constructor is hidden:
//! production code mints a `Person` only through `admit_person` in
//! `wefton-cli`; grep for `mint_unchecked` to audit every minter.

/// Proof that the ambient caller is the person on the host, admitted
/// by `admit_person`. Carries the admitted actor for audit records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    actor: String,
}

impl Person {
    /// The admitted actor (`human:<name>`), for audit records.
    #[must_use]
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// Mint a proof without asking. Only `admit_person` in
    /// `wefton-cli` may call this in production; tests use the real
    /// minter too. Hidden so the call sites stay greppable.
    #[doc(hidden)]
    #[must_use]
    pub fn mint_unchecked(actor: String) -> Self {
        Self { actor }
    }
}

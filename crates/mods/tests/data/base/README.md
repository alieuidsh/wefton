# Base role texts (read-only fixtures)

Copies of the role texts before the style/core split, taken after the
paths-only move of `crates/session-rules/prompts/` to `crates/mods/builtin/`:

- `l1_<role>.md`: the whole L1 prompt (`roles/<role>.md` at the base).
- `details_<page>.md`: the whole L2 page (`details/<page>.md` at the base);
  `l2_details` joined the shared page and the role page with one `\n`.

`tests/mod_byte_identical.rs` proves the assembled built-in texts equal these
bytes exactly. Do not edit: re-copy from the base commit instead.

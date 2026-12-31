# Use a community runtime

For the person. Verify the source and replace the sample digest with the one you independently verified. The manifest and binary paths must exist.
- `wefton runtime community list` — Check existing registrations. Skip for built-in vendors.
- `wefton runtime community add --manifest ./demo-acp.json --runtime-binary /usr/local/bin/demo-acp --pin-sha256 9f2c4a1b7e3d5f60816293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8 --accept-unverified --actor human:ann` — Admit only after review. Never use an unknown binary.
- `wefton runtime community login --runtime unverified.demo-acp --actor human:ann` — Connect the admitted runtime. Skip when already connected.
- `wefton runtime community remove --runtime unverified.demo-acp --actor human:ann` — Retire an unused runtime. Check assignments first.

More topics for `wefton guide` — [Sign in to one vendor](connect.md), [Choose API providers and ceilings](routes.md).

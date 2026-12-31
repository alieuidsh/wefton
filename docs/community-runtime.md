# Signing in to a community ACP runtime

Community programs are experimental. Agent Client Protocol (ACP) lets wefton exchange tasks and replies with a third-party AI program. Check the source before adding one.

[繁體中文](community-runtime.zh-TW.md)

On Linux, after adding a community runtime with a login directory, use its full ID from `wefton runtime community list`. Replace `unverified.demo` and `human:alex` with your runtime ID and human actor.

```sh
wefton runtime community login --runtime unverified.demo --actor human:alex
```

Wefton verifies the admitted executable and companion files and runs the CLI's `login` subcommand in Bubblewrap. Follow the prompt in your terminal. The sandbox has no network access. For a CLI that requires an online sign-in, use the import option below. Run `wefton status` to check login health. Some CLIs confirm authentication only when a session opens.

A community manifest may list `launch.sandboxed_args` (insert index plus argv tokens); wefton inserts those only for turns that run inside the Linux sandbox, not on catalog probes or unsandboxed opens.

The CLI can read and update its own store at `<data>/logins/community/<runtime id>/`. Wefton creates the store with mode `0700` on Linux. Within the sandbox, both the declared directory (for example `~/.demo`) and `/auth` point to that store. The same path in your host home stays separate. Built-in runtimes retain their own login paths. Windows community launch is unavailable.

Removing a runtime with `wefton runtime community remove` deletes its private sign-in store. Adding the same ID again starts with an empty store. Your original import folder stays in place.

## Adding one: what you confirm

Only a person can add a community runtime, with `--accept-unverified`; an agent can not. Neither wefton nor a vendor has checked the program. As a seat in a project:

- it can read the project, the tools the project uses, the files and folders you opened for it (`wefton home open`), and this computer's system folders. Nothing else of this computer is in its sandbox; `/tmp` is its own, and the protected list holds inside the project and what you opened.
- it uses the project's network, which is full unless you set it to `none`. It can send what it reads, and it can reach servers on this computer. On the full network that means loopback servers, plus abstract-socket services such as desktop, session bus and other services of the same user where the kernel cannot scope them (Linux 6.12+ scopes them; `wefton doctor` shows `sharedNetwork.abstractSocketScope` for this computer).
- in the project it writes only in its worktree.
- it may review as well as work, but only advisory: a community verdict never satisfies a required review, and under a `require` review policy it is refused outright.

The confirmation is bound to the program's hash and version. A changed program does not start until you add it again. An admission made before this confirmation still starts turns without network, and only the full network asks for the new confirmation. `wefton runtime community list` and `wefton doctor` show `network: project` or `network: none`. With the project network `none`, every seat is offline.

## Importing an existing login

If you previously signed in outside Wefton, you can explicitly copy a dedicated login folder. Inspect it first. **The unverified runtime can read everything you import.**

```sh
wefton runtime community login --runtime unverified.demo --actor human:alex --import "$HOME/.demo"
```

Import copies regular files into the store without running the CLI. It leaves the originals in place and does not synchronize later changes. A matching top-level regular file is replaced. Existing subdirectories are never merged. The maximum is 256 entries, 16 MiB in total and 16 directory levels. Links (including hard links), special files, reserved paths and paths blocked by the built-in or local `red-list.txt` rules are refused. Use a dedicated folder that contains only the intended files.

If you added the runtime before private stores were introduced, launch stops and displays the login command. Use that command or the explicit import above. Wefton never migrates your host login automatically.

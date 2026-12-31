# Build environments

On a Linux host, run `build-env/linux/build.sh [--repo <path>] [--workdir <dir>] [--require-all] <commit>` with podman installed. The default repository contains the script; the default work directory is `$WEFTON_BUILD_ROOT`, or `../build` beside the repository.

On the Windows build VM, use `build-env/windows/build.ps1 -Repo <path> -Commit <commit> [-TargetDir <absolute dir>]`; prerequisites are Rust 1.99.1, MSVC Build Tools, Windows SDK and Git for Windows. The optional `-TargetDir` reuses that folder as the Cargo target directory for incremental builds; without it each build gets a new stamped folder.

Git Bash with podman machine on Windows is also supported, but optional: it starts a VM while it runs and consumes extra resources.

The Linux and Windows builders include PDF ingest. When building an executable for distribution directly from source, use `cargo build --locked -p wefton --release --features pdf`. The default development build and CI's clippy and test steps leave PDF support off. The release check enables it.

The nightly PDF job runs `cargo nextest run -p wefton-library -p wefton --features pdf pdf` and `cargo build --release --features pdf`.

The Linux container uses `--cpus=2`, `--memory=4g`, `--memory-swap=4g`, and `--pids-limit=512` to limit resource use while allowing cargo, rustc and the test harness to run two jobs. The registry volume is shared; cargo's own lock serializes concurrent access. The image tag does not change with the Containerfile: rebuild the image by hand when the Containerfile changes.

Each build uses a frozen clone of the requested commit, never an engineer's live tree. Existing clones are reused only if clean and at the requested commit. Records and phase 2 logs are stored at `<workdir>/<sha>/record.txt` and `<workdir>/<sha>/phase2.log`. Scripts delete nothing; remove old `<workdir>/<sha>` folders by hand when no longer needed.

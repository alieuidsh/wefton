# Home tools (public)

The user's home is closed to agents. It stays closed. But most developer tools
stand in it: version managers, language runtimes, package caches. This document
describes the ONE table of those places (`crates/isolation-backends/src/home_view.rs`,
`TOOL_ROWS`): what comes into a sandbox read-only, what never does, and which
project files and commands ask for each row.

Code identifiers and host lines stay in English in every translation.

## What comes in, what never does

For each row: programs and public package caches come in read-only. Credentials,
tokens, configs whose registries may carry a password, and private sources never
do. The red list enforces the boundary inside every put-back folder; the table
names it per row so a reviewer sees it without reading that list.

| row | folders in the home | project markers | commands | never | vendor document |
|---|---|---|---|---|---|
| nvm | `.nvm` | `package.json`, `package-lock.json`, `.nvmrc`, `.node-version` | `node`, `npm`, `npx` | `~/.npmrc` (registry auth); `~/.npm` (protected, not put back) | nvm-sh/nvm README: `$NVM_DIR` (default `~/.nvm`) |
| volta | `.volta` | `package.json`, `.node-version` | `node`, `npm`, `yarn`, `pnpm`, `volta` | `~/.npmrc` | docs.volta.sh: directories |
| fnm | `.fnm`, `.local/share/fnm` | `package.json`, `.nvmrc`, `.node-version` | `node`, `npm`, `fnm` | `~/.npmrc` | Schniz/fnm manual: base dir |
| bun | `.bun`, `.cache/bun` | `package.json`, `bun.lockb`, `bunfig.toml` | `bun` | `bunfig.toml` with registry auth | bun.sh/docs: installation, cache |
| deno | `.deno`, `.cache/deno` | `deno.json`, `deno.jsonc`, `deno.lock` | `deno` | auth tokens live in the environment, not in files | docs.deno.com: `DENO_DIR`, installation |
| pnpm | `.local/share/pnpm`, `.cache/pnpm` | `package.json`, `pnpm-lock.yaml`, `pnpm-workspace.yaml` | `pnpm`, `pnpx` | `~/.npmrc` | pnpm.io: store path, global packages |
| pyenv | `.pyenv`, `.local/lib`, `.cache/pip` | `pyproject.toml`, `setup.py`, `setup.cfg`, `requirements.txt`, `Pipfile`, `poetry.lock`, `uv.lock`, `.python-version` | `python`, `python3`, `pip`, `pip3`, `pyenv` | `~/.pypirc`; `pip.conf` with index password | pyenv README: `$(pyenv root)`; pip user site and cache come with the Python rows |
| uv | `.local/share/uv`, `.cache/uv`, `.local/lib`, `.cache/pip` | `pyproject.toml`, `uv.lock`, `.python-version`, `requirements.txt` | `uv`, `uvx` | `~/.local/share/uv/credentials`; `uv.toml` index credentials | docs.astral.sh/uv: tools, cache; pip user site and cache come with the Python rows |
| pipx | `.local/share/pipx`, `.local/lib`, `.cache/pip` | `pyproject.toml`, `requirements.txt` | `pipx` | shims live in `~/.local/bin` (see localbin) | pipx.pypa.io: venvs, shims; pip user site and cache come with the Python rows |
| conda | `miniconda3`, `anaconda3`, `miniforge3`, `mambaforge` | `environment.yml`, `environment.yaml`, `conda-lock.yml` | `conda`, `mamba`, `micromamba` | `~/.condarc` with auth; `~/.conda` (protected) | docs.conda.io: install prefix, pkgs cache |
| go | `go/bin`, `go/pkg`, `.local/go` | `go.mod`, `go.sum`, `go.work` | `go`, `gofmt` | `~/.config/go/env` with proxy auth; `~/.netrc` | go.dev/doc: `GOPATH`, module cache, `GOROOT` |
| rust | (projected, not put back) | `Cargo.toml`, `Cargo.lock` | `cargo`, `rustc` | `~/.cargo/config.toml`, `credentials.toml`; the rest of `~/.cargo` | rustup.rs; cargo book; `linux_rust_toolchain.rs` |
| asdf | `.asdf` | `.tool-versions` | `asdf` | `~/.asdfrc` carries no credentials | asdf-vm.com: `$ASDF_DATA_DIR` |
| mise | `.local/share/mise`, `.cache/mise` | `.mise.toml`, `mise.toml`, `.tool-versions` | `mise` | `~/.config/mise/config.toml` with env tokens (not put back) | mise.jdx.dev: directories |
| sdkman | `.sdkman` | `.sdkmanrc`, `pom.xml`, `build.gradle`, `build.gradle.kts` | `sdk`, `java`, `javac`, `mvn`, `gradle` | config carries no credentials | sdkman.io: candidates |
| jenv | `.jenv` | `.java-version`, `pom.xml` | `jenv`, `java` | versions and shims only | jenv.be |
| rbenv | `.rbenv` | `.ruby-version`, `Gemfile`, `Gemfile.lock`, `*.gemspec` | `rbenv`, `ruby`, `gem`, `bundle`, `bundler` | `~/.gem/credentials`; `.bundle/config` with auth | rbenv README |
| rvm | `.rvm` | `.ruby-version`, `.ruby-gemset`, `Gemfile`, `Gemfile.lock` | `rvm`, `ruby`, `gem` | `~/.gem/credentials` | rvm.io: rubies, wrappers |
| dotnet | `.dotnet`, `.nuget/packages` | `global.json`, `*.csproj`, `*.fsproj`, `*.sln` | `dotnet`, `nuget` | `nuget.config` with passwords | learn.microsoft.com/dotnet; NuGet folders |
| java | `.m2/repository`, `.gradle/caches` | `pom.xml`, `build.gradle`, `build.gradle.kts`, `.sdkmanrc`, `.java-version` | `mvn`, `gradle`, `java`, `javac`, `kotlinc` | `~/.m2/settings.xml` with passwords; `~/.gradle/gradle.properties`; `~/.gradle/init.d` | maven.apache.org; gradle.org |
| localbin | `.local/bin`, `bin` | (applies with any other row, or when a script names a command found there) | (any command found there) | links are followed only to a program inside a table row's own folder or to one admitted regular file, never to a folder | XDG Base Directory; FHS |

Rust is a row with no folders: a launch projects its toolchain and public crate
cache on its own (`crates/isolation-backends/src/linux_rust_toolchain.rs`),
without the rest of `.cargo`. `~/.cargo/bin` is not added; `cargo` and `rustc`
come from the projected toolchain.

## Which rows apply

What the PROJECT uses, not a language guess alone:

- marker files in the project or a direct subfolder (see the table),
- the first words of its `package.json` scripts and of the shell scripts at its
  root (so `deno test` asks for deno even without `deno.json`),
- the first words of its check commands (at `project open` time, from the
  project's checks).

## What the agent sees

The home is never mounted for tools. What a row brings, wefton copies into its
own data folder (`<data>/home-tools/<row>/<fingerprint>/`, read-only
afterwards) and mounts only that copy, read-only, at one guest place of
wefton, `/opt/wefton/tools/<row>/...` (for example
`/opt/wefton/tools/nvm/.nvm`), the same for a worker, a reviewer, a
researcher, an integrator and a check. The dispatcher gets none: it has no
host view. Each launch gets a private bin folder, `/opt/wefton/tools/bin`,
whose entries point at the guest places, so absolute links and the shims of
pipx, uv and nvm work. An entry whose target does not come in is left out and
named. `PATH` is composed in one place, once: the bin folder stands after
wefton's own commands, the vendor's and the projected toolchain, so a tool of
the home never hides one of wefton. Folders the leader opened stay mounts and
appear under `/host` for turns, read-only; a check mounts them at
`/opt/wefton/tools/opened/<index>`.

What is judged, is judged once, while it is copied, by one function: every
file by its real path after links; only regular files, folders, and links that
stay inside the copied tree (made relative); a link that leads out becomes a
copied file when its target is an admitted program, else it is left out and
named; never sockets, pipes, devices, never anything inside wefton's data
folder, never set-uid bits. A cheap fingerprint of the source (the row's own
top levels, the red list, the table) decides at a launch whether the copy is
still right; if not, a new copy is built beside the old one, then the switch.
A row above the size limits (512 MiB a row, 1 GiB all rows together) is left
out and named: sizes are measured before anything is copied, a too-large
answer is remembered until the sources change, and the leader hears once
which folder is too large, how large, the limit, and the command that raises
it (`WEFTON_HOME_TOOLS_MAX_ROW_MB` / `WEFTON_HOME_TOOLS_MAX_STORE_MB`).
`home open` stays a mount and is judged again at every launch,
so a link swapped later, or a red list that grew, keeps it out. Only a folder
or a plain file is opened. Sockets, pipes and devices in an opened folder are
covered like secrets, and so are the sockets of running programs in the
project. The search is at the start of a launch: what a program of yours
creates in an opened folder or in the project while a sandbox runs is visible
there until the next launch. A folder that cannot be searched to its end
within 30 seconds, or that holds more to hide than fits, is not in that
launch; the leader is told once, and the agent reads that it is not there.

What is not in the table, or does not fit (protected, too large), is named
from facts, never silent, never a flood: the first words of the project's
checks and scripts that are not found on the `PATH` the sandbox really gets.
System tools count after links (`/usr/bin/python3` is present, not missing);
a refused or too large row says so, never "not installed". The leader gets
ONE notice when the project is opened and at the first turn of a project and
change, with the command that opens exactly that folder
(`wefton home open <folder> --project <id>`) and what the agents then see;
the agent is told in its first message which tools are missing.

`wefton doctor` and `project open` answer with installed rows only: brought in,
or why not. Reviewers see the same tools as the worker of the project; checks
run with the same tools at the same guest place, by name.

## Tools outside the home

A sandbox holds `/usr`, `/bin`, `/sbin`, `/lib*` and, of `/etc`, only what
programs need (names, resolver, certificates, libraries, time zone, fonts, and
the settings of Java, Python, Maven, R and TeX). What you get without doing
anything:

| you use | in the usual place | without doing anything |
|---|---|---|
| Node | distribution package, `/usr/local`, nvm, volta, fnm | works |
| Rust | rustup | works |
| Python | distribution package, `/usr/local`, pyenv, uv, conda in the home | works |
| Java | `/usr/lib/jvm`, sdkman | works |
| CUDA compiler and libraries | `/usr/local/cuda`, distribution package | `nvcc` works; no graphics card is in a sandbox |
| a tool in `/opt/<tool>`, `/snap/<tool>` or the Nix store | found by the project's own commands | opened by `project open` when the project is new, at its own path in a turn |
| a snap's own command (`/snap/bin/...`) | needs the snap service | does not work: open the snap's folder or install a package |
| anything on another disk | `/mnt`, `/media`, `/srv` | `wefton home open <path>` |

## Opening a path

`wefton home open <path> --project <id>` opens one file or folder anywhere on
the computer, read-only, for the project: once, for every seat and turn, until
`wefton home close`. The list is kept in wefton's data folder; a file inside a
project is never read as one, and no agent can change it. Never opened: `/`, a
whole home folder or what holds one, `/dev`, `/proc`, `/run`, `/sys`, `/tmp`,
wefton's data folder, and what is on the protected list. That list also holds
inside an opened folder, and for a copy of a home folder on a backup disk.

What the files of a project name outside it (links, path dependencies, data
folders) is proposed, not opened: whoever wrote the project wrote those names.
`project open` and `wefton home list` show it, and
`wefton home open --proposed [--only <path,path>] --project <id>` opens it. What
you open can be read by agents that have a network.

An opened folder outside `/opt`, `/snap` and `/nix` stands at `/host/<path>`
in a turn, not at its own path. A build that names it by its own path (a Cargo
path dependency, `file:` in `package.json`) does not find it: the agent and the
leader are told so, with the command that brings the folder into the project.

## What always holds

Every row mount at the guest place is a judged copy in the data folder,
never a home path; every row folder is a program or public cache of a row
the project uses (a Node project brings no Python user site or pip cache);
credentials, tokens, configs with passwords and private sources stay out;
a link into a refused folder brings nothing in; and a tool file changed in
the home after the copy was built changes nothing the sandbox sees.

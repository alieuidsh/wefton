# Git operations on Linux

[正體中文](security-model.zh-TW.md)

## Check the workspace before the first turn

A worker normally uses a separate Git copy and branch. Check where an existing seat works before reusing it. If the workspace is your original repository, the agent can change its `.git` directory. Your own Git commands can then act on those changes. Inspect the repository settings and hooks before using it again.

Only git-lfs and git-crypt filters are supported. A checkout that depends on another filter such as nbstripout cannot rely on it being applied. On Windows use WSL2 and keep the repository on the Linux filesystem. wefton refuses projects under `/mnt/c` that contain protected files.

## Git run by wefton

When wefton prepares an empty folder before an agent can write to it, Git runs with system and user Git settings, templates, hooks and the filesystem monitor disabled. When wefton runs Git against an agent-writable repository, it uses the confined Git path. See [the implementation](../crates/process/src/host_git.rs) and [what the agent can access](sandbox.md).

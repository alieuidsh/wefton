# Skills

A skill is a folder with a `SKILL.md` (the open Agent Skills format) and any files it needs: scripts, references, templates. wefton gives a project's agents only the skills that the leader or a person approved.

Choose one `add` command. The first applies to every role, the second only to workers. Replace `<actor>` with `human:<name>` or the lead's `agent:<agent-id>`. Check the match with `route`. Run the last line only to withdraw approval.

```sh
wefton skill add ./skills/pdf-tables --project <id> --actor <actor>
wefton skill add ./skills/pdf-tables --project <id> --actor <actor> --for worker
wefton skill list --project <id>
wefton skill route --project <id> --task "extract pdf tables"
wefton skill remove pdf-tables --project <id> --actor <actor>
```

- **What is approved** is the whole folder as it is at that moment. When a file changes, agents do not get the skill until it is added again; the leader hears it once when wefton first detects the change (`skill list` always shows it).
- **The format**: `SKILL.md` begins with `name` (the folder's name, using lowercase letters, digits and hyphens, starting with a letter or digit) and `description` (up to 1024 characters). Say what it does and when to use it: the search reads these words. At most 512 files and 8 MiB, no links (hard links neither). `.git` is left out.
- **Where the folder may be**: in the project or in a folder of your own. Not in a program's sign-in folder such as `~/.codex`; copy it out first. The approval belongs to one project.
- **Who gets which**: the dispatcher may name up to 8 skills for a task. Otherwise wefton matches the task's words against names and descriptions. The project setting `skills.link_top_k` limits automatic picks (1 to 8, default 6). A continued conversation keeps its picks. Other approved skills for that role remain available.
- **Proposals**: an agent cannot approve a skill. It writes `Proposal: skill <folder>: <why>` in its report, and the leader gets the ready command.

## Finding other skills

Before each turn, wefton checks each folder against its approved hash. With up to 40 skills available to the seat, the role context gives each a line with its name, purpose and path. Above 40, the picks come first. One line lists the other names in alphabetical order, with a count of any that do not fit in 4,608 bytes.

Even when no words match, the agent can list `/opt/wefton/other-skills/` and open `/opt/wefton/other-skills/NAME/SKILL.md` and its supporting files. Replace `NAME` with the skill name. The dispatcher can also see catalog entries for other roles to assign them, without access to their restricted folders.

## Where the picks appear

Each turn gets a fresh, read-only copy. Nothing is written into your own folders or the project's Git.

| program | reads the skills from (in its sandbox) |
| --- | --- |
| Codex, Muse, Copilot | `~/.agents/skills` |
| Grok | `~/.grok/skills` |
| pi | `/opt/wefton/skills`, by its option `--skill` |
| Antigravity | `/opt/wefton/agy-skills/.agents/skills`, in a read-only workspace passed by `--add-dir`; slash commands remain off |
| community programs | the lines and paths in the role context |

`~` is the agent's own folder in the sandbox, not yours. The picks are also at `/opt/wefton/skills` in every sandbox. On Windows agents get no skills yet.

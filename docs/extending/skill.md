# Ship a leader skill / 隨程式提供主控技能

Setup installs one bundle. Its base is `assets/skills/wefton/SKILL.md`.
Setup puts each tier beside `wefton/` in the target folder. A project
skill added at runtime is separate. Editing `assets/skills/new-skill/skill.md`
changes a pinned format fixture. It adds nothing to the bundle.

設定程式會安裝一組技能，以 `assets/skills/wefton/SKILL.md` 為入口。
各層的資料夾都與目標下的 `wefton/` 同層。執行時加入的專案技能另行管理。
修改 `assets/skills/new-skill/skill.md` 只會變更格式測試範本，無法加入隨附技能。

## Add a second-tier skill / 新增第二層技能

1. Create `assets/skills/wefton-example/SKILL.md` with the following content.
   Use English for the agent. Keep the description on one line, at most
   200 characters, with its purpose before “use when” and trigger after it.
   建立下列英文檔案。單行描述限 200 個字元，「use when」前寫用途，後寫使用時機。

   ```markdown
   ---
   name: wefton-example
   description: Explains the example checklist. Use when the leader requests that checklist.
   ---

   Agents write English. Check the task ID and the reported revision together.
   ```

2. Link `wefton-example` from `assets/skills/wefton-leader/SKILL.md`. Shorten
   the entry as needed. The entire entry, including frontmatter, must fit
   4,096 bytes. Deeper files and individual test references have an 8,192-byte
   cap. Setup installs each tier's `SKILL.md` and the bundled pages in
   `wefton-leader/references/`.
   在第一層加入技能名稱，必要時精簡文字。含檔頭的第一層上限為 4,096 位元組，
   深層檔案與每份測試參考資料上限為 8,192 位元組。安裝內容包括各層的 `SKILL.md`
   與 `wefton-leader/references/` 中隨附的參考資料。

3. Append this row to `skills` in `assets/skills/catalog.json` and the name
   once to the top-level `role_delivery.leader` array. Keep `wefton-leader`
   as the only tier 1. The role list documents the intended reader.
   在技能目錄的 `skills` 加入下列資料，並在頂層 `role_delivery.leader` 加入一次技能名稱。
   第一層只保留 `wefton-leader`。角色清單記錄預期讀者。

   ```json
   {"tier":2,"name":"wefton-example","destination":"wefton-example/SKILL.md","role_delivery":["leader"]}
   ```

4. Add five positive and five negative prompts to
   `assets/skills/trigger-prompts.jsonl`, one object per line. Use the following ten
   examples for this exercise.
   在提示檔加入下列五筆應觸發與五筆不應觸發的範例，每行一筆。

   ```jsonl
   {"skill":"wefton-example","prompt":"Show the example checklist","should_trigger":true}
   {"skill":"wefton-example","prompt":"Read the example checklist","should_trigger":true}
   {"skill":"wefton-example","prompt":"Use the example checklist for this task","should_trigger":true}
   {"skill":"wefton-example","prompt":"Check the ID and revision with the example checklist","should_trigger":true}
   {"skill":"wefton-example","prompt":"Show the leader the example checklist","should_trigger":true}
   {"skill":"wefton-example","prompt":"Sort these numbers","should_trigger":false}
   {"skill":"wefton-example","prompt":"Debug the parser","should_trigger":false}
   {"skill":"wefton-example","prompt":"Review the test","should_trigger":false}
   {"skill":"wefton-example","prompt":"Translate a message","should_trigger":false}
   {"skill":"wefton-example","prompt":"Rename the project","should_trigger":false}
   ```

5. In `crates/setup/src/setup_skills/embedded_tiers.rs` append this entry
   to `SHIPPED_LEADER_TIERS`. The installer in
   `crates/setup/src/setup_skills/embedded.rs` hashes and copies these bytes.
   將下列項目加入內嵌清單。安裝程式會對清單中的內容計算雜湊並複製。

   ```rust
   ShippedLeaderTier {
       name: "wefton-example",
       destination: "wefton-example/SKILL.md",
       body: include_str!("../../../../assets/skills/wefton-example/SKILL.md"),
   },
   ```

## Verify delivery / 驗證安裝

Run `shipped_leader_skill_catalog_meets_contract` in
`crates/skills/tests/it/content_contract.rs`. Leaving out step 5 must fail.
Run `sr_pm16_n2_setup_copy_lays_down_all_shipped_tiers` in
`crates/wefton/tests/it/sr_pm16_acceptance.rs` to compare installed bytes.
With the rebuilt program and a fresh, private, empty skills target on Linux,
set `TARGET` to its absolute path and run the following commands.

執行上述目錄測試，省略步驟 5 時必須失敗。再以安裝測試比對內容。
在 Linux 上使用重新建置的程式，將 `TARGET` 設為全新、空白、私有的技能目錄絕對路徑，
然後在原始碼根目錄執行下列指令。

```sh
WEFTON_SKILLS_DIR="$TARGET" wefton setup --operation skills
WEFTON_SKILLS_DIR="$TARGET" wefton setup --operation skills-copy --target "$TARGET" --confirmed
cmp assets/skills/wefton-example/SKILL.md "$TARGET/wefton-example/SKILL.md"
```

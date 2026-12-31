# Check saved update policy / 檢查更新政策

In `crates/policy-rules/src/native_policy.rs`, vary `SavedPolicyInput` in
`resolve_saved_policy`. An explicit choice wins over the project choice.
Only when both are absent does the billing default apply. This pure rule
does not register a setting or authorize a policy change.

在上述純規則測試不同輸入。明確選擇優先於專案選擇，兩者皆無才使用計費預設值。
這項規則不會登錄設定或授權變更政策。

Run `a2b_saved_policy_precedence_explicit_over_project` and
`a2b_saved_policy_precedence_project_over_billing` in
`crates/policy-rules/tests/it/acceptance_project_native.rs`.
Check the selected source as well as its value.

執行上述測試，同時確認選擇的來源與值。

# Windows CIDR rules / Windows CIDR 規則

`validate_cidr_policy` in `crates/isolation-backends/src/win_network.rs`
returns `windows_native_cidr_policy_not_in_first_release`. The rule types
do not provide an installation path. A domain argument cannot activate
a native CIDR policy.

上述驗證函式會拒絕原生 CIDR 政策。目前無法透過規則型別安裝政策，
也無法透過網域參數啟用。

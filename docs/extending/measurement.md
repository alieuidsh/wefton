# Resource observations / 資源觀測

`observe_resources` and `measure_disk_categories` in
`crates/isolation-backends/src/win_measure.rs` return unsupported.
The comparison fixtures in `crates/isolation-backends/src/linux_compare.rs`
do not supply Windows measurements. There is no built-in sampler here
to extend by adding a category.

上述 Windows 資源觀測與磁碟量測函式會回報不支援。Linux 比較測試不提供 Windows
量測結果。目前無法藉由新增分類擴充取樣功能。

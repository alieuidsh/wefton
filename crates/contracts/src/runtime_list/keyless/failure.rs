// Verification errors can reach terminals and audit records. Never include
// attacker-controlled field names, values or parser diagnostics.
macro_rules! failures {
    ($($kind:ident => $message:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum Failure { $($kind),+ }

        impl Failure {
            pub fn message(self) -> &'static str {
                match self { $(Self::$kind => $message),+ }
            }

            pub fn public(detail: &str) -> Option<&'static str> {
                match detail { $($message => Some($message),)+ _ => None }
            }
        }
    }
}

failures! {
    Pins => "Workflow repository or owner ID is unset / 尚未設定工作流程的儲存庫或擁有者編號",
    Envelope => "Invalid workflow envelope fields / 工作流程簽署信封欄位無效",
    Media => "Expected a Sigstore v0.3 bundle / 需要 Sigstore v0.3 簽署套件",
    Material => "Expected one certificate and one log entry / 需要一張憑證及一筆日誌紀錄",
    Log => "Unexpected Rekor log or entry kind / Rekor 日誌或紀錄類型不符",
    Set => "Invalid Rekor signed entry timestamp / Rekor 紀錄的時間戳記簽章無效",
    Chain => "Invalid Fulcio certificate path / Fulcio 憑證鏈無效",
    Window => "Signing time outside certificate validity / 簽署時間超出憑證有效期",
    Usage => "Missing code signing permission / 憑證缺少程式碼簽署用途",
    Key => "Expected a P-256 signing key / 需要 P-256 簽署金鑰",
    Extensions => "Invalid or duplicate certificate extension / 憑證擴充欄位無效或重複",
    San => "Unexpected workflow SAN URI / 工作流程的 SAN URI 不符",
    Issuer => "Unexpected workflow token issuer / 工作流程權杖簽發者不符",
    Signer => "Unexpected build signer URI / 建置簽署者 URI 不符",
    Caller => "Unexpected calling workflow URI / 呼叫端工作流程 URI 不符",
    Trigger => "Unexpected workflow trigger / 工作流程觸發事件不符",
    Runner => "Expected a GitHub-hosted runner / 需要 GitHub 託管的執行器",
    Ref => "Unexpected source repository ref / 來源儲存庫分支不符",
    Repository => "Unexpected repository ID / 儲存庫編號不符",
    Owner => "Unexpected repository owner ID / 儲存庫擁有者編號不符",
    Dsse => "Invalid DSSE envelope / DSSE 信封無效",
    Signature => "Invalid DSSE signature / DSSE 簽章無效",
    Statement => "Invalid in-toto provenance statement / in-toto 來源聲明無效",
    Subject => "Invalid statement subject digest / 聲明主體摘要無效",
    Payload => "Runtime list differs from attested digest / 執行階段清單與證明摘要不符",
    Body => "Rekor entry does not match the attestation / Rekor 紀錄與證明不符",
    Proof => "Invalid Rekor inclusion proof / Rekor 收錄證明無效",
    Checkpoint => "Rekor checkpoint size or root mismatch / Rekor 檢查點大小或根雜湊不符",
    Note => "Invalid Rekor checkpoint signature / Rekor 檢查點簽章無效",
    Issued => "Signing time outside the hour after issue / 簽署時間不在清單核發後一小時內",
}

//! Offline source: public-good trusted_root.json in @sigstore/tuf 4.0.1 seeds.json.
//! Snapshot SHA-256 6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.
//! This seed does not identify a sigstore/root-signing commit. The Fulcio
//! chain starts at 2022-04-13T20:06:15Z and Rekor v1 at 2021-01-12T11:53:27Z.
//! Neither entry has an end date in the seed.
//! Before release, compare both with a reviewed upstream snapshot over the
//! network and record the commit here (see SECURITY.md release checklist).

use super::{Failure, verify::b64};
use sha2::{Digest, Sha256};

pub(super) const WORKFLOW: &str =
    "https://github.com/alieuidsh/wefton/.github/workflows/runtime-list.yml@refs/heads/main";
const REPOSITORY_ID: u64 = 1_449_253_898;
const OWNER_ID: u64 = 127_293_456;

const ROOT: &str = concat!(
    "MIIB9zCCAXygAwIBAgIUALZNAPFdxHPwjeDloDwyYChAO/4wCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMM",
    "c2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMTEwMDcxMzU2NTlaFw0zMTEwMDUxMzU2",
    "NThaMCoxFTATBgNVBAoTDHNpZ3N0b3JlLmRldjERMA8GA1UEAxMIc2lnc3RvcmUwdjAQBgcqhkjOPQIB",
    "BgUrgQQAIgNiAAT7XeFT4rb3PQGwS4IajtLk3/OlnpgangaBclYpsYBr5i+4ynB07ceb3LP0OIOZdxex",
    "X69c5iVuyJRQ+Hz05yi+UF3uBWAlHpiS5sh0+H2GHE7SXrk1EC5m1Tr19L9gg92jYzBhMA4GA1UdDwEB",
    "/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRYwB5fkUWlZql6zJChkyLQKsXF+jAfBgNV",
    "HSMEGDAWgBRYwB5fkUWlZql6zJChkyLQKsXF+jAKBggqhkjOPQQDAwNpADBmAjEAj1nHeXZp+13NWBNa",
    "+EDsDP8G1WWg1tCMWP/WHPqpaVo0jhsweNFZgSs0eE7wYI4qAjEA2WB9ot98sIkoF3vZYdd3/VtWB5b9",
    "TNMea7Ix/stJ5TfcLLeABLE4BNJOsQ4vnBHJ",
);
#[cfg(test)]
const ROOT_SHA256: &str = "3ba7b6cc4e95469d4d334b49cb257ad8537076fa84b0ca87ff4ecfe6a54680c1";
const INTERMEDIATE: &str = concat!(
    "MIICGjCCAaGgAwIBAgIUALnViVfnU0brJasmRkHrn/UnfaQwCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMM",
    "c2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMjA0MTMyMDA2MTVaFw0zMTEwMDUxMzU2",
    "NThaMDcxFTATBgNVBAoTDHNpZ3N0b3JlLmRldjEeMBwGA1UEAxMVc2lnc3RvcmUtaW50ZXJtZWRpYXRl",
    "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE8RVS/ysH+NOvuDZyPIZtilgUF9NlarYpAd9HP1vBBH1U5CV7",
    "7LSS7s0ZiH4nE7Hv7ptS6LvvR/STk798LVgMzLlJ4HeIfF3tHSaexLcYpSASr1kS0N/RgBJz/9jWCiXn",
    "o3sweTAOBgNVHQ8BAf8EBAMCAQYwEwYDVR0lBAwwCgYIKwYBBQUHAwMwEgYDVR0TAQH/BAgwBgEB/wIB",
    "ADAdBgNVHQ4EFgQU39Ppz1YkEZb5qNjpKFWixi4YZD8wHwYDVR0jBBgwFoAUWMAeX5FFpWapesyQoZMi",
    "0CrFxfowCgYIKoZIzj0EAwMDZwAwZAIwPCsQK4DYiZYDPIaDi5HFKnfxXx6ASSVmERfsynYBiX2X6SJR",
    "nZU84/9DZdnFvvxmAjBOt6QpBlc4J/0DxvkTCqpclvziL6BCCPnjdlIB3Pu3BxsPmygUY7Ii2zbdCdli",
    "iow=",
);
#[cfg(test)]
const INTERMEDIATE_SHA256: &str =
    "15d795348226b4649f750f5802592c393bee7cc53c3b86982175b7ad087efe47";
const REKOR: &str = concat!(
    "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwrkBbmLSGtks4L3qX6",
    "yYY0zufBnhC8Ur/iy55GhWP/9A/bY2LhC30M9+RYtw==",
);
#[cfg(test)]
const REKOR_SHA256: &str = "c0d23d6ad406973f9559f3ba2d1ca01f84147d8ffc5b8445c224f98b9591801d";
const LOG_ID: &str = "wNI9atQGlz+VWfO6LRygH4QUfY/8W4RFwiT5i5WRgB0=";

#[derive(Clone, Copy)]
pub(super) struct Identity {
    pub workflow: &'static str,
    pub repository: u64,
    pub owner: u64,
}

// Stable byte layout for scripts/package-release.sh. Read the verifier's
// actual pins without running an executable from the staging directory.
#[repr(C)]
struct WorkflowPins {
    tag: [u8; 16],
    repository: [u8; 8],
    owner: [u8; 8],
}

static PINS: WorkflowPins = WorkflowPins {
    tag: *b"WEFTON-GHA-PINS1",
    repository: REPOSITORY_ID.to_le_bytes(),
    owner: OWNER_ID.to_le_bytes(),
};

pub(super) fn production() -> Identity {
    // Keep the complete record addressable even in optimized builds.
    let pins = std::hint::black_box(&PINS);
    Identity {
        workflow: WORKFLOW,
        repository: u64::from_le_bytes(pins.repository),
        owner: u64::from_le_bytes(pins.owner),
    }
}

impl Identity {
    pub fn configured(self) -> Result<(), Failure> {
        if self.owner == 0 || self.repository == 0 {
            return Err(Failure::Pins);
        }
        Ok(())
    }
}

pub(super) struct Trust {
    pub identity: Identity,
    pub root: Vec<u8>,
    pub intermediate: Vec<u8>,
    pub log: Vec<u8>,
}

impl Trust {
    pub fn public_good(identity: Identity) -> Result<Self, Failure> {
        let log = b64(REKOR).ok_or(Failure::Log)?;
        if Sha256::digest(&log)[..] != b64(LOG_ID).ok_or(Failure::Log)? {
            return Err(Failure::Log);
        }
        Ok(Self {
            identity,
            root: b64(ROOT).ok_or(Failure::Chain)?,
            intermediate: b64(INTERMEDIATE).ok_or(Failure::Chain)?,
            log,
        })
    }
}

#[test]
fn compiled_trust_matches_snapshot() {
    use super::hex;
    use rustls_pki_types::CertificateDer;
    let trust = Trust::public_good(production()).unwrap();
    assert_eq!(hex(&Sha256::digest(&trust.root)), ROOT_SHA256);
    assert_eq!(
        hex(&Sha256::digest(&trust.intermediate)),
        INTERMEDIATE_SHA256
    );
    assert_eq!(hex(&Sha256::digest(&trust.log)), REKOR_SHA256);
    assert_eq!(&Sha256::digest(&trust.log)[..], b64(LOG_ID).unwrap());
    webpki::anchor_from_trusted_cert(&CertificateDer::from(trust.root)).unwrap();
    webpki::EndEntityCert::try_from(&CertificateDer::from(trust.intermediate)).unwrap();
    assert!(super::verify::p256_point(&trust.log).is_some());
}

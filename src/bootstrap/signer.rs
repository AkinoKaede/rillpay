use super::keystore;
use alloy::{
    network::TxSigner,
    primitives::{Address, Signature},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fmt,
    path::{Path, PathBuf},
};
use url::Url;

/// Live sweep executor backed by any Alloy `TxSigner` (Ethereum V3 keystore or cloud KMS/HSM).
pub struct Executor {
    source: String,
    signer: Box<dyn TxSigner<Signature> + Send + Sync>,
}

impl fmt::Debug for Executor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Executor")
            .field("source", &self.source)
            .field("address", &self.address())
            .finish()
    }
}

impl Executor {
    fn new(
        source: impl Into<String>,
        signer: impl TxSigner<Signature> + Send + Sync + 'static,
    ) -> Self {
        Self {
            source: source.into(),
            signer: Box::new(signer),
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn address(&self) -> Address {
        self.signer.address()
    }

    pub fn signer(&self) -> &(dyn TxSigner<Signature> + Send + Sync) {
        self.signer.as_ref()
    }
}

#[derive(Debug, Clone)]
pub enum ExecutorConfig {
    Disabled,
    Keystore(PathBuf),
    Kms(KmsSpec),
}

impl ExecutorConfig {
    pub fn from_env(dir: Option<&Path>) -> Result<Self> {
        let setting = |name: &str| env::var_os(name).filter(|s| !s.is_empty());
        let path = setting("RILLPAY_EXECUTOR_KEYSTORE_FILE").map(PathBuf::from);
        let password = keystore::password_configured();
        if let Some(kms) = setting("RILLPAY_EXECUTOR_KMS") {
            ensure!(
                path.is_none() && !password,
                "Set either RILLPAY_EXECUTOR_KMS or executor keystore settings, not both"
            );
            let spec = kms.to_str().context("Invalid RILLPAY_EXECUTOR_KMS")?;
            return Ok(Self::Kms(KmsSpec::parse(spec)?));
        }
        if let Some(path) = path {
            return Ok(Self::Keystore(path));
        }
        if let Some(path) = dir.map(|d| d.join("executor.json"))
            && path.try_exists()?
        {
            return Ok(Self::Keystore(path));
        }
        ensure!(
            !password,
            "Executor password configured without an executor keystore"
        );
        Ok(Self::Disabled)
    }

    pub async fn load(&self) -> Result<Option<Executor>> {
        match self {
            Self::Disabled => Ok(None),
            Self::Kms(spec) => load_kms(spec).await.map(Some),
            Self::Keystore(path) => {
                let path = path.clone();
                tokio::task::spawn_blocking(move || {
                    let signer = keystore::unlock(&path)?;
                    Ok(Some(Executor::new(path.display().to_string(), signer)))
                })
                .await?
            }
        }
    }
}

/// Parsed `RILLPAY_EXECUTOR_KMS` specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KmsSpec {
    Aws(String),
    Azure(String),
    Gcp {
        project: String,
        location: String,
        key_ring: String,
        key_name: String,
        version: u64,
    },
}

fn parse_aws(value: &str) -> Result<KmsSpec> {
    let key_id = value.trim();
    ensure!(
        !key_id.is_empty() && !key_id.chars().any(char::is_whitespace),
        "Invalid AWS KMS key ID in RILLPAY_EXECUTOR_KMS"
    );
    Ok(KmsSpec::Aws(key_id.to_owned()))
}

fn parse_azure(value: &str) -> Result<KmsSpec> {
    let key_id = value.trim();
    let url = Url::parse(key_id).context("Invalid Azure Key Vault URL in RILLPAY_EXECUTOR_KMS")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Azure Key Vault key ID must be an HTTPS URL without credentials, query, or fragment"
    );
    let segments: Vec<&str> = url.path_segments().map_or_else(Vec::new, Iterator::collect);
    let valid_path = match segments.as_slice() {
        ["keys", name] => !name.is_empty(),
        ["keys", name, version] => !name.is_empty() && !version.is_empty(),
        _ => false,
    };
    ensure!(
        valid_path,
        "Azure Key Vault key ID must match https://<vault>.vault.azure.net/keys/<name>[/<version>]"
    );
    Ok(KmsSpec::Azure(key_id.to_owned()))
}

fn parse_gcp(value: &str) -> Result<KmsSpec> {
    let parts: Vec<&str> = value.trim().split('/').collect();
    let [
        "projects",
        project,
        "locations",
        location,
        "keyRings",
        key_ring,
        "cryptoKeys",
        key_name,
        "cryptoKeyVersions",
        version_str,
    ] = parts.as_slice()
    else {
        bail!(
            "GCP KMS key must match projects/<project>/locations/<location>/keyRings/<ring>/cryptoKeys/<key>/cryptoKeyVersions/<version>"
        );
    };
    for segment in [project, location, key_ring, key_name] {
        ensure!(
            !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_graphic() && b != b'/'),
            "Invalid GCP KMS resource name in RILLPAY_EXECUTOR_KMS"
        );
    }
    let version = version_str
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
        .context("Invalid GCP KMS key version in RILLPAY_EXECUTOR_KMS")?;
    Ok(KmsSpec::Gcp {
        project: (*project).to_owned(),
        location: (*location).to_owned(),
        key_ring: (*key_ring).to_owned(),
        key_name: (*key_name).to_owned(),
        version,
    })
}

impl KmsSpec {
    pub fn parse(raw: &str) -> Result<Self> {
        let (provider, value) = raw
            .trim()
            .split_once(':')
            .context("RILLPAY_EXECUTOR_KMS must start with aws:, azure:, or gcp:")?;
        match provider {
            "aws" => parse_aws(value),
            "azure" => parse_azure(value),
            "gcp" => parse_gcp(value),
            _ => bail!("Unsupported RILLPAY_EXECUTOR_KMS provider {provider:?}"),
        }
    }
}

async fn load_kms(spec: &KmsSpec) -> Result<Executor> {
    match spec {
        KmsSpec::Aws(key_id) => load_aws(key_id).await,
        KmsSpec::Azure(key_id) => load_azure(key_id).await,
        KmsSpec::Gcp {
            project,
            location,
            key_ring,
            key_name,
            version,
        } => load_gcp(project, location, key_ring, key_name, *version).await,
    }
}

#[cfg(feature = "kms-aws")]
async fn load_aws(key_id: &str) -> Result<Executor> {
    use alloy::signers::aws::{AwsSigner, aws_sdk_kms};

    let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let client = aws_sdk_kms::Client::new(&config);
    let signer = AwsSigner::new(client, key_id.to_owned(), None)
        .await
        .with_context(|| format!("Failed to initialize AWS KMS signer for {key_id}"))?;
    Ok(Executor::new(format!("AWS KMS key {key_id}"), signer))
}

#[cfg(not(feature = "kms-aws"))]
async fn load_aws(_key_id: &str) -> Result<Executor> {
    bail!("AWS KMS executor requires building rillpay with --features kms-aws")
}

#[cfg(feature = "kms-azure")]
async fn load_azure(key_id: &str) -> Result<Executor> {
    use alloy::signers::azure::{
        AzureSigner,
        azure_core::credentials::{Secret, TokenCredential},
        azure_identity::{
            ClientSecretCredential, ManagedIdentityCredential, ManagedIdentityCredentialOptions,
            UserAssignedId, WorkloadIdentityCredential,
        },
    };
    use std::sync::Arc;

    let env_var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let credential: Arc<dyn TokenCredential> = if env_var("AZURE_FEDERATED_TOKEN_FILE").is_some() {
        WorkloadIdentityCredential::new(None)
            .context("Failed to initialize Azure Workload Identity credential")?
    } else if let Some(secret) = env_var("AZURE_CLIENT_SECRET") {
        let tenant_id = env_var("AZURE_TENANT_ID")
            .context("AZURE_TENANT_ID is required when AZURE_CLIENT_SECRET is set")?;
        let client_id = env_var("AZURE_CLIENT_ID")
            .context("AZURE_CLIENT_ID is required when AZURE_CLIENT_SECRET is set")?;
        ClientSecretCredential::new(&tenant_id, client_id, Secret::new(secret), None)
            .context("Failed to initialize Azure Client Secret credential")?
    } else {
        let options = env_var("AZURE_CLIENT_ID").map(|id| ManagedIdentityCredentialOptions {
            user_assigned_id: Some(UserAssignedId::ClientId(id)),
            ..ManagedIdentityCredentialOptions::default()
        });
        ManagedIdentityCredential::new(options)
            .context("Failed to initialize Azure Managed Identity credential")?
    };
    let signer = AzureSigner::from_key_id(key_id, credential, None, None)
        .await
        .with_context(|| format!("Failed to initialize Azure Key Vault signer for {key_id}"))?;
    Ok(Executor::new(
        format!("Azure Key Vault key {key_id}"),
        signer,
    ))
}

#[cfg(not(feature = "kms-azure"))]
async fn load_azure(_key_id: &str) -> Result<Executor> {
    bail!("Azure Key Vault executor requires building rillpay with --features kms-azure")
}

#[cfg(feature = "kms-gcp")]
async fn load_gcp(
    project: &str,
    location: &str,
    key_ring: &str,
    key_name: &str,
    version: u64,
) -> Result<Executor> {
    use alloy::signers::gcp::{
        GcpKeyRingRef, GcpSigner, KeySpecifier,
        gcloud_sdk::{
            GoogleApi,
            google::cloud::kms::v1::key_management_service_client::KeyManagementServiceClient,
        },
    };

    let resource = format!(
        "projects/{project}/locations/{location}/keyRings/{key_ring}/cryptoKeys/{key_name}/cryptoKeyVersions/{version}"
    );
    let specifier = KeySpecifier::new(
        GcpKeyRingRef::new(project, location, key_ring),
        key_name,
        version,
    );
    let client = GoogleApi::from_function(
        KeyManagementServiceClient::new,
        "https://cloudkms.googleapis.com",
        None,
    )
    .await
    .context("Failed to initialize GCP KMS client")?;
    let signer = GcpSigner::new(client, specifier, None)
        .await
        .with_context(|| format!("Failed to initialize GCP KMS signer for {resource}"))?;
    Ok(Executor::new(format!("GCP KMS key {resource}"), signer))
}

#[cfg(not(feature = "kms-gcp"))]
async fn load_gcp(
    _project: &str,
    _location: &str,
    _key_ring: &str,
    _key_name: &str,
    _version: u64,
) -> Result<Executor> {
    bail!("GCP KMS executor requires building rillpay with --features kms-gcp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kms_specs() -> Result<()> {
        assert_eq!(
            KmsSpec::parse("aws:arn:aws:kms:us-east-1:123456789012:key/abcd-1234")?,
            KmsSpec::Aws("arn:aws:kms:us-east-1:123456789012:key/abcd-1234".to_owned())
        );
        assert_eq!(
            KmsSpec::parse("aws:alias/rillpay-executor")?,
            KmsSpec::Aws("alias/rillpay-executor".to_owned())
        );
        assert_eq!(
            KmsSpec::parse("azure:https://my-vault.vault.azure.net/keys/executor/v1")?,
            KmsSpec::Azure("https://my-vault.vault.azure.net/keys/executor/v1".to_owned())
        );
        assert_eq!(
            KmsSpec::parse("azure:https://my-hsm.managedhsm.azure.net/keys/executor")?,
            KmsSpec::Azure("https://my-hsm.managedhsm.azure.net/keys/executor".to_owned())
        );
        assert_eq!(
            KmsSpec::parse(
                "gcp:projects/my-proj/locations/global/keyRings/rillpay/cryptoKeys/executor/cryptoKeyVersions/2"
            )?,
            KmsSpec::Gcp {
                project: "my-proj".to_owned(),
                location: "global".to_owned(),
                key_ring: "rillpay".to_owned(),
                key_name: "executor".to_owned(),
                version: 2,
            }
        );
        Ok(())
    }

    #[test]
    fn rejects_malformed_kms_specs() {
        for invalid in [
            "",
            "local:/tmp/key",
            "aws:",
            "aws:key with space",
            "azure:http://my-vault.vault.azure.net/keys/executor",
            "azure:https://my-vault.vault.azure.net/secrets/executor",
            "azure:https://my-vault.vault.azure.net/keys/executor?api-version=7.4",
            "azure:https://user@my-vault.vault.azure.net/keys/executor",
            "gcp:projects/p/locations/l/keyRings/r/cryptoKeys/k",
            "gcp:projects/p/locations/l/keyRings/r/cryptoKeys/k/cryptoKeyVersions/0",
            "gcp:projects/p/locations/l/keyRings/r/cryptoKeys/k/cryptoKeyVersions/abc",
        ] {
            assert!(KmsSpec::parse(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[tokio::test]
    async fn reports_missing_kms_feature() -> Result<()> {
        let cases = [
            (
                !cfg!(feature = "kms-aws"),
                "aws:alias/rillpay",
                "--features kms-aws",
            ),
            (
                !cfg!(feature = "kms-azure"),
                "azure:https://my-vault.vault.azure.net/keys/executor",
                "--features kms-azure",
            ),
            (
                !cfg!(feature = "kms-gcp"),
                "gcp:projects/p/locations/global/keyRings/r/cryptoKeys/k/cryptoKeyVersions/1",
                "--features kms-gcp",
            ),
        ];
        for (missing, raw, flag) in cases {
            if missing {
                let spec = KmsSpec::parse(raw)?;
                let err = ExecutorConfig::Kms(spec).load().await.unwrap_err();
                assert!(err.to_string().contains(flag));
            }
        }
        Ok(())
    }
}

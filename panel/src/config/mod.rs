use laravel::config::Section;

#[derive(Clone, Section)]
pub struct Panel {
    /// The socket that `respaldo-vault --panel <path>` opens.
    #[env("RESPALDO_VAULT_SOCKET", required)]
    pub vault_socket: String,

    /// Lets webhooks reach addresses that are not on the public internet, such as an ntfy server at home.
    #[env("RESPALDO_ALLOW_INTERNAL_WEBHOOKS", default = false)]
    pub allow_internal_webhooks: bool,

    /// Where the panel leaves a copy of its data every hour, for the vault that runs with `--panel-data <folder>`.
    #[env("RESPALDO_COPY_FOLDER")]
    pub copy_folder: Option<String>,

    /// The proxies that may say who the visitor is.
    #[env("RESPALDO_TRUSTED_PROXIES", separator = ",")]
    pub trusted_proxies: Vec<String>,
}

//! Local MCP server: speaks on standard input and output, opens no network port.
fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => chambre_noire::mcp::run(),
        Some("--version") => Ok(println!("chambre-noire-mcp {}", env!("CARGO_PKG_VERSION"))),
        Some(_) => Ok(println!(
            "Serveur MCP de Chambre noire, à lancer par Claude (entrée et sortie standard, aucun port réseau).\n\
             Il utilise la bibliothèque de l'application, ouverte ou fermée. Ses autorisations se règlent dans\n\
             l'application, ou avec : chambre-noire-cli assistant"
        )),
    }
}

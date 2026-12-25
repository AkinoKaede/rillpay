#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rillpay::run().await
}

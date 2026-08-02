#[derive(Debug, Clone, PartialEq)]
pub enum AppState {
    Idle,
    CountingCoins(u64), // Amount in cents
    WithdrawReady(u64), // Amount in cents
}

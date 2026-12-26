/// User intents emitted by stateless screens and UI components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    RefreshDevices,
    ConnectDevice(String),
    StopMirroring,
    ToggleAudio,
    CycleTheme,
    SetShowUsbGuide(bool),
    DismissError,
    SendKey(u32),
    RotateDevice,
}

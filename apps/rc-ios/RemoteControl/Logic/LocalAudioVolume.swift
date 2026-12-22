/// Local stream levels are written only by this controller. Rust audio snapshots also carry
/// host volume and format updates, and have no revision to distinguish older local commands.
struct LocalAudioVolume {
    private var controlsLocalVolume = false

    mutating func markLocalChange() { controlsLocalVolume = true }

    mutating func set(_ value: Int, commit: Bool, in audio: SessionAudioState) -> (state: SessionAudioState, commandVolume: Int) {
        markLocalChange()
        let clamped = SessionAudioState.clampVolume(value)
        var next = audio
        next.applyLocalVolume(clamped)
        if commit && next.volume == 0 {
            next.enabled = false
            next.volume = next.lastNonzeroVol
        }
        // Send the slider value, not the retained level for the next unmute.
        return (next, clamped)
    }

    func merge(_ snapshot: SessionAudioState, with current: SessionAudioState) -> SessionAudioState {
        guard controlsLocalVolume else { return snapshot }
        var next = snapshot
        next.enabled = current.enabled
        next.volume = current.volume
        next.lastNonzeroVol = current.lastNonzeroVol
        return next
    }
}

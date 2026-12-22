import SwiftUI

struct SessionAudioSection: View {
    @ObservedObject var model: AppModel

    var body: some View {
        Section {
            if model.audioEnabled {
                SessionVolumeSlider(
                    title: "传回本机", volume: model.audio.displayVolume, active: model.audio.isAudible,
                    onMute: model.toggleStreamAudio, onSetVolume: model.setAudioVolume
                )
                Toggle("无损 PCM", isOn: lossless)
                Picker("声道", selection: channels) {
                    Text("单声道").tag(1)
                    Text("立体声").tag(2)
                }
            } else {
                Button("启用电脑声音") { model.setAudioEnabled(true) }
            }
            SessionVolumeSlider(
                title: "对方电脑", volume: model.audio.hostVolume, active: model.audio.hostVolume > 0,
                onMute: model.toggleHostAudioMute, onSetVolume: model.setHostAudioVolume
            )
        } header: {
            Text("声音")
        } footer: {
            Text(model.audioEnabled ? model.audio.statusSummary : "未启用声音传回；仍可调节电脑音量。")
        }
    }

    private var lossless: Binding<Bool> {
        Binding(get: { model.audio.lossless }, set: { model.setAudioOptions(lossless: $0, channels: model.audio.channels) })
    }

    private var channels: Binding<Int> {
        Binding(get: { model.audio.channels }, set: { model.setAudioOptions(lossless: model.audio.lossless, channels: $0) })
    }
}

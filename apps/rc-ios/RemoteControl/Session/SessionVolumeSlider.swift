import SwiftUI

/// Use a native slider for VoiceOver adjustments; commit once on release, or immediately when adjusted without a drag.
struct SessionVolumeSlider: View {
    let title: LocalizedStringKey
    let volume: Int
    let active: Bool
    let onMute: () -> Void
    let onSetVolume: (Int, Bool) -> Void
    @State private var dragValue: Double?

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            LabeledContent {
                Text((dragValue ?? Double(volume)) / 100, format: .percent.precision(.fractionLength(0)))
            } label: {
                Text(title)
            }
            .monospacedDigit()
            .accessibilityHidden(true)
            HStack {
                Button(action: onMute) {
                    Label(active ? "静音" : "取消静音", systemImage: active ? "speaker.wave.2" : "speaker.slash")
                        .labelStyle(.iconOnly)
                        .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
                }
                .buttonStyle(.borderless)
                .accessibilityHint(Text(title))
                .disabled(dragValue != nil)
                Slider(value: selection, in: 0...100, step: 1, onEditingChanged: editingChanged)
                    .accessibilityLabel(Text(title))
                    .accessibilityValue(Text((dragValue ?? Double(volume)) / 100, format: .percent.precision(.fractionLength(0))))
            }
        }
        .onDisappear { if dragValue != nil { editingChanged(false) } }
    }

    private var selection: Binding<Double> {
        Binding(get: { dragValue ?? Double(volume) }, set: { value in
            let dragging = dragValue != nil
            if dragging { dragValue = value }
            onSetVolume(Int(value.rounded()), !dragging)
        })
    }

    private func editingChanged(_ editing: Bool) {
        if editing {
            dragValue = Double(volume)
        } else if let value = dragValue {
            dragValue = nil
            onSetVolume(Int(value.rounded()), true)
        }
    }
}

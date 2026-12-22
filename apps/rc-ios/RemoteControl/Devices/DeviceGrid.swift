import SwiftUI

/// Grid of device cards: one flexible column in compact width (iPhone, Slide Over, narrow windows),
/// adaptive columns of at least `Theme.Size.cardMinWidth` in regular width (iPad).
struct DeviceGrid: View {
    let model: AppModel
    let devices: [DeviceItem]

    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    private var columns: [GridItem] {
        if horizontalSizeClass == .regular {
            return [GridItem(.adaptive(minimum: Theme.Size.cardMinWidth), spacing: Theme.Spacing.l)]
        }
        return [GridItem(.flexible(), spacing: Theme.Spacing.l)]
    }

    var body: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: Theme.Spacing.l) {
            ForEach(devices) { device in
                DeviceCard(model: model, device: device)
            }
        }
    }
}

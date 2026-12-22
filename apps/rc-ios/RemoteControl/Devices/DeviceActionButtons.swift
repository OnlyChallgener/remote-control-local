import SwiftUI

/// Remember-request buttons of a device card: 拒绝/同意, 取消, or 记住.
struct DeviceActionButtons: View {
    let model: AppModel
    let status: DeviceStatus

    /// Label height inside the bordered buttons; with the style's own insets each button
    /// comes out about 44 pt tall (same as KeyBar's 发送).
    private static let labelMinHeight: CGFloat = 30

    var body: some View {
        HStack(spacing: Theme.Spacing.s) {
            if status.askIn {
                Button(action: refuse) {
                    Text("拒绝").frame(minHeight: Self.labelMinHeight)
                }
                .buttonStyle(.bordered)
                // Bold label: white on the accent fill needs the weight to stay readable.
                Button(action: agree) {
                    Text("同意").bold().frame(minHeight: Self.labelMinHeight)
                }
                .buttonStyle(.borderedProminent)
            } else if status.askOut {
                Button(action: cancel) {
                    Text("取消").frame(minHeight: Self.labelMinHeight)
                }
                .buttonStyle(.bordered)
            } else if status.showsRememberButton {
                Button(action: remember) {
                    Text("记住").frame(minHeight: Self.labelMinHeight)
                }
                .buttonStyle(.bordered)
            }
        }
    }

    private func refuse() { model.refuseRemember(status.device) }
    private func agree() { model.agreeRemember(status.device) }
    private func cancel() { model.cancelRemember(status.device) }
    private func remember() { model.remember(status.device) }
}

import SwiftUI

/// The device actions, shared by the card's ellipsis menu and its context menu.
struct DeviceMenuItems: View {
    let model: AppModel
    let device: DeviceItem
    var onRename: (() -> Void)? = nil

    private var isRetryableOrOffline: Bool {
        device.status == "refused" || device.status == "unreachable" || device.status == "offline"
    }

    var body: some View {
        Text(device.remembered
             ? model.tr("已互相记住 · 电脑后台运行服务时也能连", "Remembered · Can connect while the computer's background service is running")
             : model.tr("未记住 · 需要双方同意后才能长期保存", "Not remembered · Both sides must agree to save"))
        if let onRename {
            Button(action: onRename) {
                Label(model.tr("修改备注名", "Rename"), systemImage: "pencil")
            }
        }
        if !device.remembered && device.isOnline && device.ask == "none" {
            Button(action: remember) {
                Label("记住这台电脑", systemImage: "star")
            }
        }
        if device.ask == "out" {
            Button(action: cancelRemember) {
                Label("取消记住请求", systemImage: "xmark")
            }
        }
        if isRetryableOrOffline {
            Button(action: retry) {
                Label("重新连接检测", systemImage: "arrow.clockwise")
            }
        }
        if device.remembered || isRetryableOrOffline {
            Button(role: .destructive, action: forget) {
                Label(device.remembered ? "忘记并删除这台电脑" : "从列表移除", systemImage: "trash")
            }
        }
    }

    private func remember() { model.remember(device) }
    private func cancelRemember() { model.cancelRemember(device) }
    private func retry() { model.retry(device) }
    private func forget() { model.forget(device) }
}

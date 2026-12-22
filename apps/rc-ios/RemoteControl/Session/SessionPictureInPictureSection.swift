import SwiftUI

struct SessionPictureInPictureSection: View {
    @ObservedObject var model: AppModel
    let onAction: () -> Void

    var body: some View {
        Section {
            Button {
                onAction()
                model.togglePictureInPicture()
            } label: {
                Label(model.pictureInPicturePhase == .idle
                      ? model.tr("开启画中画", "Start Picture in Picture")
                      : model.tr("关闭画中画", "Stop Picture in Picture"),
                      systemImage: model.pictureInPicturePhase == .idle ? "pip.enter" : "pip.exit")
            }
            .disabled(model.pictureInPicturePhase == .stopping ||
                      (model.pictureInPicturePhase == .idle && !model.canStartPictureInPicture))
        } footer: {
            Text(model.isPictureInPictureSupported
                 ? model.tr("切换 App 后可继续观看整个远程显示器，包括当前窗口以外的内容。声音遵从当前设置。",
                            "Watch the entire remote display, including content outside the focused window, while using other apps. Your sound settings stay unchanged.")
                 : model.tr("此设备不支持画中画。", "Picture in Picture is not supported on this device."))
        }
    }
}

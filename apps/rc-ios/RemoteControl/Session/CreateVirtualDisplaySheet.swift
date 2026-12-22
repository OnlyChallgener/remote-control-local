import SwiftUI

struct CreateVirtualDisplaySheet: View {
    @ObservedObject var model: AppModel
    @State private var automatic: Bool
    @State private var width: String
    @State private var height: String
    @State private var hz: String

    private static let resolutions = [(1920, 1080), (2560, 1440), (2560, 1600), (3440, 1440), (3840, 2160)]
    private static let refreshRates = [60, 90, 120, 144, 165, 240]

    init(model: AppModel) {
        self.model = model
        let pref = model.vdisplayPreferences
        _automatic = State(initialValue: pref.autoMode)
        _width = State(initialValue: String(pref.custom.width))
        _height = State(initialValue: String(pref.custom.height))
        _hz = State(initialValue: String(pref.custom.hz))
    }

    var body: some View {
        NavigationStack {
            Form {
                if model.creatingDisplayForNoDisplay {
                    Text("对方没有可用显示器，新建虚拟屏即可开始控制。")
                }
                if model.vdriverStatus == .installed {
                    sizeSection
                } else {
                    driverSection
                }
                if let error = model.vdisplayError {
                    Text(error).foregroundStyle(.red)
                }
                if model.virtualDisplayCount >= AppModel.maxVirtualDisplays {
                    Text("已达到 \(AppModel.maxVirtualDisplays) 块虚拟屏的上限")
                }
            }
            .navigationTitle("新建虚拟屏")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消", action: model.dismissCreateVirtualDisplay)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("创建", action: create)
                        .disabled(model.vdriverStatus != .installed || !model.canOpenVirtualDisplay || (!automatic && custom?.isValid != true))
                }
            }
        }
        .modifier(AppAppearanceModifier())
    }

    private var sizeSection: some View {
        Section {
            Picker("尺寸", selection: $automatic) {
                Text("跟随本机").tag(true)
                Text("自定义").tag(false)
            }
            .pickerStyle(.segmented)
            if automatic {
                let spec = model.followingControllerSpec
                LabeledContent {
                    Text("\(spec.width)×\(spec.height) · \(spec.hz) Hz")
                } label: {
                    Text("本机横屏规格")
                }
            } else {
                Menu("分辨率预设") {
                    ForEach(Self.resolutions.indices, id: \.self) { index in
                        let (w, h) = Self.resolutions[index]
                        Button("\(w)×\(h)") { width = String(w); height = String(h) }
                    }
                }
                TextField("宽度（像素）", text: $width).keyboardType(.numberPad)
                TextField("高度（像素）", text: $height).keyboardType(.numberPad)
                Menu("刷新率预设") {
                    ForEach(Self.refreshRates, id: \.self) { rate in
                        Button("\(rate) Hz") { hz = String(rate) }
                    }
                }
                TextField("刷新率（Hz）", text: $hz).keyboardType(.numberPad)
            }
        } footer: {
            if !automatic {
                Text("长边 1280–3840，短边 720–2160，支持横屏和竖屏。刷新率 60–240 Hz。")
                    .foregroundStyle(custom?.isValid == true ? Color.secondary : Color.orange)
            }
        }
    }

    private var driverSection: some View {
        Section("虚拟屏驱动") {
            switch model.vdriverStatus {
            case .installing:
                ProgressView("正在对方电脑上安装…")
            case .failed:
                Text(model.vdriverError.isEmpty ? "驱动安装失败" : model.vdriverError).foregroundStyle(.red)
                Button("重试安装", action: model.installVirtualDisplayDriver)
            case .notInstalled:
                Text("需要在对方电脑上安装虚拟屏驱动。安装需要管理员权限。")
                Button("远程安装", action: model.installVirtualDisplayDriver)
            case .installed:
                EmptyView()
            }
        }
    }

    private var custom: VirtualDisplaySpec? {
        guard let w = Int(width), let h = Int(height), let hz = Int(hz) else { return nil }
        return VirtualDisplaySpec(width: w, height: h, hz: hz)
    }

    private func create() {
        model.createVirtualDisplay(followController: automatic, custom: custom)
    }
}

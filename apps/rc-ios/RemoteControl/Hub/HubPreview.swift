import SwiftUI
import UIKit

/// The hub's live desktop preview. It borrows the session's video layer only while the hub is
/// active (fullscreen takes ownership when it shows), fitted into the frame with the picture's aspect.
final class HubPreviewView: UIView {
    var streamSize = CGSize(width: 1920, height: 1080) { didSet { if streamSize != oldValue { setNeedsLayout() } } }
    var outerRadius: CGFloat = 12 { didSet { if outerRadius != oldValue { setNeedsLayout() } } }
    var isActive = false
    private let video: VideoPipeline
    private weak var model: AppModel?
    private let stageBorderLayer = CALayer()

    init(video: VideoPipeline, model: AppModel) {
        self.video = video
        self.model = model
        super.init(frame: .zero)
        backgroundColor = UIColor(red: 0.055, green: 0.059, blue: 0.071, alpha: 1)
        layer.masksToBounds = true
        stageBorderLayer.borderColor = UIColor(white: 1.0, alpha: 0.14).cgColor
        stageBorderLayer.borderWidth = 0.75
        stageBorderLayer.isHidden = true
        layer.addSublayer(stageBorderLayer)
        isUserInteractionEnabled = false
        // Smart Invert must not turn the remote desktop into a negative.
        accessibilityIgnoresInvertColors = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil && isActive && model?.layer == .hub {
            video.claimHost(self)
            setNeedsLayout()
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard isActive, model?.layer == .hub, video.isHost(self) else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if video.displayLayer.superlayer !== layer {
            layer.insertSublayer(video.displayLayer, at: 0)
        }
        let fit = HubStageFit.compute(
            fw: bounds.width,
            fh: bounds.height,
            pw: Int(streamSize.width),
            ph: Int(streamSize.height),
            outerR: outerRadius
        )
        video.displayLayer.frame = fit.rect
        video.displayLayer.cornerRadius = fit.hasStage ? fit.innerR : 0
        video.displayLayer.masksToBounds = fit.hasStage
        stageBorderLayer.frame = fit.rect
        stageBorderLayer.cornerRadius = fit.innerR
        stageBorderLayer.isHidden = !fit.hasStage
        CATransaction.commit()
    }
}

struct HubPreview: UIViewRepresentable {
    let model: AppModel
    let streamSize: CGSize
    let active: Bool
    var outerRadius: CGFloat = 12

    func makeUIView(context: Context) -> HubPreviewView {
        let v = HubPreviewView(video: RcBridge.shared.video, model: model)
        v.isActive = active
        v.outerRadius = outerRadius
        v.streamSize = streamSize
        if active && model.layer == .hub {
            RcBridge.shared.video.claimHost(v)
        }
        return v
    }

    func updateUIView(_ v: HubPreviewView, context: Context) {
        v.isActive = active
        v.outerRadius = outerRadius
        v.streamSize = streamSize
        if active && model.layer == .hub {
            RcBridge.shared.video.claimHost(v)
        }
    }

    static func dismantleUIView(_ v: HubPreviewView, coordinator: ()) {
        v.isActive = false
        RcBridge.shared.video.releaseHost(v)
    }
}

/// Fallback look for an app whose icon has not arrived: a tinted tile with an SF Symbol, by
/// app key (same keys as Android's appVisualFor).
struct AppVisual {
    let top: Color
    let bottom: Color
    let symbol: String

    private static func rgb(_ hex: UInt32) -> Color {
        Color(
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }

    private init(_ top: UInt32, _ bottom: UInt32, _ symbol: String) {
        self.top = Self.rgb(top)
        self.bottom = Self.rgb(bottom)
        self.symbol = symbol
    }

    private static let table: [String: AppVisual] = {
        var t: [String: AppVisual] = [:]
        let code = AppVisual(0x2574B8, 0x195690, "chevron.left.forwardslash.chevron.right")
        t["vscode"] = code
        t["code"] = code
        t["cursor"] = AppVisual(0x2E3440, 0x191D24, "chevron.left.forwardslash.chevron.right")
        t["chrome"] = AppVisual(0x3F4654, 0x272C36, "globe")
        let edge = AppVisual(0x1D6B8A, 0x154E6B, "globe")
        t["edge"] = edge
        t["msedge"] = edge
        t["firefox"] = AppVisual(0xC2592B, 0x8F3816, "globe")
        t["brave"] = AppVisual(0xB94D2B, 0x873018, "shield")
        let wechat = AppVisual(0x2AA259, 0x1F7F44, "bubble.left.and.bubble.right")
        t["wechat"] = wechat
        t["weixin"] = wechat
        t["qq"] = AppVisual(0x374151, 0x1F2937, "bubble.left.and.bubble.right")
        t["telegram"] = AppVisual(0x2A87B8, 0x1B6189, "paperplane")
        t["discord"] = AppVisual(0x535BB8, 0x3B418B, "headphones")
        t["slack"] = AppVisual(0x5A3762, 0x3D2343, "number")
        let lark = AppVisual(0x2475B8, 0x185489, "bubble.left.and.bubble.right")
        t["feishu"] = lark
        t["lark"] = lark
        t["dingtalk"] = AppVisual(0x2276BA, 0x16558A, "bubble.left.and.bubble.right")
        t["onenote"] = AppVisual(0x6D3B8E, 0x4F286A, "doc.text")
        t["notion"] = AppVisual(0x383A40, 0x202226, "doc.text")
        t["obsidian"] = AppVisual(0x60439B, 0x412B70, "doc.text")
        let term = AppVisual(0x2C2D31, 0x191A1D, "terminal")
        for k in ["term", "terminal", "windowsterminal", "wt", "pwsh", "powershell", "cmd"] { t[k] = term }
        let folder = AppVisual(0x4B89D8, 0x3068B5, "folder")
        t["folder"] = folder
        t["explorer"] = folder
        let music = AppVisual(0xB83B3B, 0x8B2828, "music.note")
        t["music"] = music
        t["cloudmusic"] = music
        t["spotify"] = AppVisual(0x26934B, 0x196834, "music.note")
        t["qqmusic"] = AppVisual(0x2B8C59, 0x1C663F, "music.note")
        t["winword"] = AppVisual(0x285EA8, 0x1B427A, "doc.text")
        t["excel"] = AppVisual(0x277B4A, 0x1A5733, "tablecells")
        t["powerpnt"] = AppVisual(0xB84E32, 0x87331D, "play.rectangle")
        let notepad = AppVisual(0x3B6682, 0x26475D, "square.and.pencil")
        t["notepad"] = notepad
        t["notepad++"] = notepad
        t["steam"] = AppVisual(0x2A3E59, 0x192638, "gamecontroller")
        let proxy = AppVisual(0x34567A, 0x213A55, "network")
        t["v2rayn"] = proxy
        t["clash"] = proxy
        t["remote-control"] = AppVisual(0x2F5E9E, 0x1E4172, "display")
        return t
    }()

    static let fallback = AppVisual(0x434752, 0x2A2D35, "macwindow")

    static func of(_ appKey: String) -> AppVisual {
        table[appKey.lowercased()] ?? fallback
    }
}

/// App icon from the computer, or the tinted fallback tile.
struct AppIconTile: View {
    let appKey: String
    let icon: UIImage?
    let size: CGFloat
    let radius: CGFloat
    var unboxed: Bool = false

    var body: some View {
        if let icon {
            if unboxed {
                Image(uiImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFit()
                    .frame(width: size, height: size)
                    .accessibilityIgnoresInvertColors()
                    .accessibilityHidden(true)
            } else {
                Image(uiImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFit()
                    .frame(width: size, height: size)
                    .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
                    .accessibilityIgnoresInvertColors()
                    .accessibilityHidden(true)
            }
        } else {
            let v = AppVisual.of(appKey)
            RoundedRectangle(cornerRadius: radius, style: .continuous)
                .fill(LinearGradient(colors: [v.top, v.bottom], startPoint: .top, endPoint: .bottom))
                .frame(width: size, height: size)
                .overlay {
                    Image(systemName: v.symbol)
                        .font(.system(size: size * 0.5, weight: .semibold))
                        .foregroundStyle(.white)
                }
                .accessibilityHidden(true)
        }
    }
}

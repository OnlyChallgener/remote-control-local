import SwiftUI
import UIKit

@main
struct RemoteControlApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var model = AppModel()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            ZStack {
                switch model.layer {
                case .devices:
                    DevicesView(model: model)
                        .transition(.opacity)
                case .hub:
                    HubView(model: model)
                        .transition(.opacity)
                case .fullscreen:
                    SessionView(model: model)
                        .transition(.opacity)
                }
            }
            .animation(Theme.Motion.fade, value: model.layer)
            .modifier(AppAppearanceModifier())
            .modifier(FileReceiveConsent(model: model))
            .sheet(isPresented: Binding(
                get: { model.createVirtualDisplayOpen },
                set: { if !$0 { model.dismissCreateVirtualDisplay() } }
            )) {
                CreateVirtualDisplaySheet(model: model)
            }
            .onAppear { model.start() }
            .onChange(of: model.layer) { layer in
                if layer == .devices { model.unlockOrientation() }
                // The layers swap in place, without navigation: tell VoiceOver the screen changed.
                UIAccessibility.post(notification: .screenChanged, argument: nil)
            }
        }
        .onChange(of: scenePhase) { phase in
            // Only .background pauses the picture: .inactive is also Split View, Slide Over and
            // Control Center, where the desktop is still on screen.
            switch phase {
            case .active: model.didBecomeActive()
            case .background: model.didEnterBackground()
            default: break
            }
        }
    }
}

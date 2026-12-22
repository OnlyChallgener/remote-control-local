# Relative mouse lock — iPad hardware checks

Use a real iPad, a Bluetooth or USB mouse and a Windows session. Simulator input does not validate pointer capture.

1. Open the remote desktop full screen. In **More Options**, select **Lock External Mouse**. In a 3D viewport, drag repeatedly in one direction: rotation must continue past the iPad's screen edges. Moving up/right must move up/right. Changing the view zoom must not change the delta gain.
2. Check slow movement, left/right/middle, both side buttons if present, vertical and horizontal wheel, and keyboard modifiers. A single click or notch must not be sent twice. No absolute jump should precede a drag or scroll.
3. Hold a button and a key while pressing **Esc**; repeat with the on-screen **Unlock Mouse** button, unplugging the mouse and opening Control Center. Windows must not retain pressed input. After unlocking, the normal toolbar, pointer, touch and Pencil paths must work again.
4. Try without a mouse and in Split View. A denied request must not trap input or send relative movement. Reconnection or returning from the background must not silently re-enable capture.
5. Switch hosts or monitors, disconnect, and open PiP after unlocking. In every case any captured movement from the previous session must be ignored.

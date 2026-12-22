# QR scanner acceptance

Use the iOS build under test and a Windows v0.5.7 host. Generate a fresh pairing QR in the
Remote Control console. Keep the host display readable and do not use a production
connection code in a recording or bug report.

| Check | Expected result |
| --- | --- |
| Scan the Windows QR in portrait and landscape | The preview is upright; a code in the frame is read once. The sheet closes and Add has the code. Nothing is submitted until you tap Add. |
| Add and connect after scanning a fresh code | The existing import and host consent flow succeeds. Use a new code for a retry if the previous attempt redeemed it. |
| Hold a QR entirely outside the guide, then move it into the guide | It is ignored outside and read inside. A QR crossing the border may be recognized. |
| Hold an unrelated QR in view for several seconds, then show the pairing QR | One hint is shown; the scanner continues and accepts the pairing QR. No URL opens. |
| Resize the scanner on iPad or rotate during capture | The framing guide stays centered and the active scan region follows it. If the OS interrupts camera access, the scanner resumes when access returns. |
| On a device with a torch, turn it on, then back out or finish scanning | The light turns off. Reopen the scanner and verify it starts with the torch off. Devices without a torch have no torch button. |
| Close and immediately reopen during startup; background and then foreground while scanning | No late callback fills the code after closing. The second attempt starts cleanly, and the camera privacy indicator disappears when not scanning. |
| Deny camera access on first opening and return to Add | No camera capture starts, and manual paste still works. Allow camera access in Settings and return to verify that scanning now starts. |

The simulator tests the scan gate and normalized geometry. Camera preview, torch,
interruption recovery and the complete Windows pairing flow require real hardware.

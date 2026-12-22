package com.rc.android.state

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LanInterfaceFilterTest {
    @Test fun rejectsVpnEvenOnLanNamedInterfaces() {
        assertTrue(isActiveLan("wlan0", vpn = false, cellularOnly = false))
        assertFalse(isActiveLan("wlan0", vpn = true, cellularOnly = false))
        assertFalse(isActiveLan("tun0", vpn = false, cellularOnly = false))
        assertFalse(isActiveLan("eth0", vpn = false, cellularOnly = true))
        assertFalse(isActiveLan(null, vpn = false, cellularOnly = false))
    }

    @Test fun acceptsWifiHotspotAndUsbTetherInterfaces() {
        for (name in listOf("wlan0", "wlan1", "ap0", "swlan0", "softap0", "rndis0", "ncm0", "eth0", "bt-pan")) {
            assertTrue("$name should be accepted as LAN/hotspot", isLanInterfaceName(name))
        }
    }

    @Test fun rejectsCellularVpnAndLoopbackInterfaces() {
        for (name in listOf("", "lo", "rmnet_data0", "r_rmnet_data1", "ccmni0", "tun0", "wg0", "tailscale0", "clat4", "v4-rmnet_data0", "dummy0", "ims0")) {
            assertFalse("$name should be rejected", isLanInterfaceName(name))
        }
    }
}

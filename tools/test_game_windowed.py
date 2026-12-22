"""独立测试游戏 2：超自然行动组型（窗口化、不锁鼠标的 3D 射击靶场）。"""

import argparse
import ctypes as c
from ctypes import wintypes as w
import math
import random
import sys
import time


class RAWINPUTHEADER(c.Structure):
    _fields_ = [("dwType", w.DWORD), ("dwSize", w.DWORD),
                ("hDevice", w.HANDLE), ("wParam", w.WPARAM)]


class RAWMOUSE(c.Structure):
    _fields_ = [("usFlags", w.USHORT), ("ulButtons", w.ULONG),
                ("ulRawButtons", w.ULONG), ("lLastX", w.LONG),
                ("lLastY", w.LONG), ("ulExtraInformation", w.ULONG)]


class RAWINPUT(c.Structure):
    _fields_ = [("header", RAWINPUTHEADER), ("mouse", RAWMOUSE)]


class RAWINPUTDEVICE(c.Structure):
    _fields_ = [("usUsagePage", w.USHORT), ("usUsage", w.USHORT),
                ("dwFlags", w.DWORD), ("hwndTarget", w.HWND)]


class PAINTSTRUCT(c.Structure):
    _fields_ = [("hdc", w.HDC), ("erase", w.BOOL), ("rect", w.RECT),
                ("restore", w.BOOL), ("update", w.BOOL), ("reserved", c.c_byte * 32)]


WNDPROC = c.WINFUNCTYPE(c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class WNDCLASS(c.Structure):
    _fields_ = [("style", w.UINT), ("proc", WNDPROC), ("clsExtra", c.c_int),
                ("wndExtra", c.c_int), ("instance", w.HINSTANCE), ("icon", w.HICON),
                ("cursor", w.HANDLE), ("background", w.HBRUSH),
                ("menuName", w.LPCWSTR), ("className", w.LPCWSTR)]


user = c.WinDLL("user32", use_last_error=True)
gdi = c.WinDLL("gdi32", use_last_error=True)
kernel = c.WinDLL("kernel32", use_last_error=True)


def bind(dll, name, result, *args):
    fn = getattr(dll, name)
    fn.restype, fn.argtypes = result, args
    return fn


I, U, H, P, S = c.c_int, w.UINT, w.HANDLE, c.c_void_p, w.LPCWSTR
bind(kernel, "GetModuleHandleW", H, S)
bind(user, "RegisterClassW", w.ATOM, P)
bind(user, "CreateWindowExW", H, U, S, S, U, I, I, I, I, H, H, H, P)
bind(user, "DefWindowProcW", c.c_ssize_t, H, U, w.WPARAM, w.LPARAM)
bind(user, "GetMessageW", I, P, H, U, U)
bind(user, "TranslateMessage", I, P)
bind(user, "DispatchMessageW", c.c_ssize_t, P)
bind(user, "PostQuitMessage", None, I)
bind(user, "SetTimer", c.c_size_t, H, c.c_size_t, U, P)
bind(user, "RegisterRawInputDevices", I, P, U, U)
bind(user, "GetRawInputData", U, H, U, P, P, U)
bind(user, "GetClientRect", I, H, P)
bind(user, "BeginPaint", H, H, P)
bind(user, "EndPaint", I, H, P)
bind(user, "InvalidateRect", I, H, P, I)
bind(user, "FillRect", I, H, P, H)
bind(gdi, "CreateCompatibleDC", H, H)
bind(gdi, "CreateCompatibleBitmap", H, H, I, I)
bind(gdi, "SelectObject", H, H, H)
bind(gdi, "GetStockObject", H, I)
bind(gdi, "SetDCBrushColor", U, H, U)
bind(gdi, "SetTextColor", U, H, U)
bind(gdi, "SetBkMode", I, H, I)
bind(gdi, "TextOutW", I, H, I, I, S, I)
bind(gdi, "BitBlt", I, H, I, I, I, I, H, I, I, U)
bind(gdi, "DeleteObject", I, H)
bind(gdi, "DeleteDC", I, H)


def checked(result):
    if not result:
        raise c.WinError(c.get_last_error())
    return result


def wrap_angle(deg):
    return (deg + 180.0) % 360.0 - 180.0


class WindowedGame:
    """全程不调用 ClipCursor、不隐藏系统光标，只吃相对 Raw Input 转动视角。"""

    def __init__(self, seed=7):
        self.rng = random.Random(seed)
        self.focused = False
        self.yaw = 0.0
        self.pitch = 0.0
        self.score = 0
        self.hit_flash = 0
        self.shot_flash = 0
        self.rel_count = 0
        self.abs_count = 0
        self.last_rel_time = 0.0
        self.targets = []
        for i in range(6):
            self.targets.append([i * 60.0 - 150.0, self.rng.uniform(-18.0, 18.0)])

    def has_recent_relative(self, now=None):
        now = time.monotonic() if now is None else now
        return self.last_rel_time > 0.0 and (now - self.last_rel_time) < 2.5

    def on_shoot(self):
        if not self.focused:
            return
        self.shot_flash = 5
        for t in self.targets:
            dyaw = wrap_angle(t[0] - self.yaw)
            dpitch = t[1] - self.pitch
            if math.hypot(dyaw, dpitch) <= 5.5:
                self.score += 1
                self.hit_flash = 10
                t[0] = (self.yaw + self.rng.uniform(45.0, 315.0)) % 360.0
                t[1] = self.rng.uniform(-22.0, 22.0)
                break

    def on_raw(self, mouse, now=None):
        if not self.focused:
            return
        if mouse.usFlags & 1:
            self.abs_count += 1
            return
        if mouse.lLastX == 0 and mouse.lLastY == 0:
            return
        self.rel_count += 1
        self.last_rel_time = time.monotonic() if now is None else now
        self.yaw = (self.yaw + mouse.lLastX * 0.15) % 360.0
        self.pitch = max(-55.0, min(55.0, self.pitch - mouse.lLastY * 0.15))

    def tick(self):
        if self.hit_flash > 0:
            self.hit_flash -= 1
        if self.shot_flash > 0:
            self.shot_flash -= 1


def draw(dc, width, height, game, font_hud):
    brush = checked(gdi.GetStockObject(18))

    def box(x, y, wdt, hgt, color):
        if wdt <= 0 or hgt <= 0:
            return
        gdi.SetDCBrushColor(dc, color)
        checked(user.FillRect(dc, c.byref(w.RECT(x, y, x + wdt, y + hgt)), brush))

    hud_h = 92
    cy = hud_h + (height - hud_h) // 2
    cx = width // 2
    px_per_deg = width / 90.0
    horizon_y = int(cy + game.pitch * px_per_deg)
    horizon_y = max(hud_h, min(height, horizon_y))

    # 天空与地面（紫蓝配色，一眼和游戏1区分）
    box(0, hud_h, width, horizon_y - hud_h, 0x3C2232)
    box(0, horizon_y, width, height - horizon_y, 0x24202C)
    box(0, horizon_y - 1, width, 3, 0xB882D8)

    for deg in range(0, 360, 15):
        dyaw = wrap_angle(deg - game.yaw)
        if abs(dyaw) <= 50.0:
            x = int(cx + dyaw * px_per_deg)
            is_major = (deg % 45 == 0)
            box(x, hud_h, 2 if is_major else 1, height - hud_h, 0x62486A if is_major else 0x423048)

    for pdeg in range(-45, 50, 15):
        y = int(cy + (game.pitch - pdeg) * px_per_deg)
        if hud_h < y < height:
            box(0, y, width, 1, 0x423048)

    for tyaw, tpitch in game.targets:
        dyaw = wrap_angle(tyaw - game.yaw)
        dpitch = tpitch - game.pitch
        if abs(dyaw) <= 50.0 and abs(dpitch) <= 40.0:
            tx = int(cx + dyaw * px_per_deg)
            ty = int(cy - dpitch * px_per_deg)
            if ty > hud_h + 24:
                box(tx - 24, ty - 24, 48, 48, 0x20A0FF)
                box(tx - 15, ty - 15, 30, 30, 0xF8F8F8)
                box(tx - 6, ty - 6, 12, 12, 0x1070FF)

    cross_color = 0x50FF70 if game.hit_flash > 0 else (0x40E0FF if game.shot_flash > 0 else 0xFFFFFF)
    box(cx - 14, cy - 1, 29, 3, cross_color)
    box(cx - 1, cy - 14, 3, 29, cross_color)

    box(0, 0, width, hud_h, 0x241622)
    gdi.SetBkMode(dc, 1)
    checked(gdi.SelectObject(dc, font_hud))
    rel_ok = game.has_recent_relative()
    status = "已收到游戏鼠标移动（正常转视角）" if rel_ok else "未收到游戏鼠标移动（请按 Ctrl+Alt+Shift+G 开启）"
    line1 = f"【2. 超自然型 · 不锁鼠标 3D 靶场】   {status}   得分：{game.score}"
    line2 = f"本游戏全程不锁鼠标（远控不会自动切换）  |  按 Ctrl+Alt+Shift+G 原地开/关，关掉立刻可点桌面  |  相对包：{game.rel_count}  普通包：{game.abs_count}"
    gdi.SetTextColor(dc, 0x90FF90 if rel_ok else 0x70D0FF)
    checked(gdi.TextOutW(dc, 16, 14, line1, len(line1)))
    gdi.SetTextColor(dc, 0xEAEAEA)
    checked(gdi.TextOutW(dc, 16, 50, line2, len(line2)))


def paint(hwnd, game, font_hud):
    ps = PAINTSTRUCT()
    screen = checked(user.BeginPaint(hwnd, c.byref(ps)))
    buf = bitmap = old = None
    try:
        r = w.RECT()
        checked(user.GetClientRect(hwnd, c.byref(r)))
        if r.right <= 0 or r.bottom <= 0:
            return
        buf = checked(gdi.CreateCompatibleDC(screen))
        bitmap = checked(gdi.CreateCompatibleBitmap(screen, r.right, r.bottom))
        old = checked(gdi.SelectObject(buf, bitmap))
        draw(buf, r.right, r.bottom, game, font_hud)
        checked(gdi.BitBlt(screen, 0, 0, r.right, r.bottom, buf, 0, 0, 0x00CC0020))
    finally:
        if old:
            gdi.SelectObject(buf, old)
        if buf:
            gdi.DeleteDC(buf)
        if bitmap:
            gdi.DeleteObject(bitmap)
        user.EndPaint(hwnd, c.byref(ps))


def self_test():
    assert c.sizeof(RAWINPUTHEADER) == 24
    assert c.sizeof(RAWMOUSE) == 24
    assert c.sizeof(RAWINPUT) == 48
    g = WindowedGame()
    g.focused = True
    g.on_raw(RAWMOUSE(usFlags=1, lLastX=30000, lLastY=30000), now=1.0)
    assert g.abs_count == 1 and g.rel_count == 0 and g.yaw == 0.0
    g.on_raw(RAWMOUSE(lLastX=50, lLastY=-10), now=2.0)
    assert g.rel_count == 1 and g.yaw > 0 and g.has_recent_relative(now=3.0)
    print("PASS: test_game_windowed self-test ok")


def run():
    try:
        set_dpi = bind(user, "SetProcessDpiAwarenessContext", I, P)
        set_dpi(c.c_void_p(-4))
    except AttributeError:
        pass

    game = WindowedGame()
    error = None

    @WNDPROC
    def proc(hwnd, msg, wp, lp):
        nonlocal error
        try:
            if msg == 0x000F:
                paint(hwnd, game, font_hud)
                return 0
            if msg == 0x0113:
                game.tick()
                checked(user.InvalidateRect(hwnd, None, False))
                return 0
            if msg == 0x00FF:
                try:
                    data = RAWINPUT()
                    size = U(c.sizeof(data))
                    n = user.GetRawInputData(lp, 0x10000003, c.byref(data),
                                             c.byref(size), c.sizeof(RAWINPUTHEADER))
                    if n != 0xFFFFFFFF and n >= c.sizeof(data) and data.header.dwType == 0:
                        game.on_raw(data.mouse)
                finally:
                    result = user.DefWindowProcW(hwnd, msg, wp, lp)
                return result
            if msg == 0x0007:
                game.focused = True
            elif msg in (0x0008, 0x0010, 0x0002) or (msg == 0x001C and not wp):
                game.focused = False
            elif msg == 0x0201:
                game.on_shoot()
            if msg == 0x0002:
                user.PostQuitMessage(0)
                return 0
            return user.DefWindowProcW(hwnd, msg, wp, lp)
        except BaseException as exc:
            error = exc
            user.PostQuitMessage(1)
            return 0

    create_font = bind(gdi, "CreateFontW", H, I, I, I, I, I, U, U, U, U, U, U, U, U, S)
    font_hud = checked(create_font(-18, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, "Microsoft YaHei UI"))
    try:
        instance = checked(kernel.GetModuleHandleW(None))
        load_cursor = bind(user, "LoadCursorW", H, H, P)
        wc = WNDCLASS(proc=proc, instance=instance, cursor=checked(load_cursor(None, 32512)),
                      className="RcTestGameWindowed")
        checked(user.RegisterClassW(c.byref(wc)))
        default_pos = -2147483648
        hwnd = checked(user.CreateWindowExW(0, wc.className, "测试游戏2：超自然型（不锁鼠标 3D 靶场）",
                                            0x10CF0000, default_pos, default_pos, 980, 620,
                                            None, None, instance, None))
        device = RAWINPUTDEVICE(1, 2, 0, hwnd)
        checked(user.RegisterRawInputDevices(c.byref(device), 1, c.sizeof(device)))
        checked(user.SetTimer(hwnd, 1, 16, None))
        msg = w.MSG()
        while error is None:
            result = user.GetMessageW(c.byref(msg), None, 0, 0)
            if result == -1:
                raise c.WinError(c.get_last_error())
            if not result:
                break
            user.TranslateMessage(c.byref(msg))
            user.DispatchMessageW(c.byref(msg))
        if error is not None:
            raise error
    finally:
        gdi.DeleteObject(font_hud)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if c.sizeof(c.c_void_p) != 8:
        sys.exit("64-bit Python required")
    if parser.parse_args().self_test:
        self_test()
    else:
        run()

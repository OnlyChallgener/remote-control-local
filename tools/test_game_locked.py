"""独立测试游戏 1：方舟型（锁鼠标 + 隐藏光标的 3D 射击靶场）。"""

import argparse
import ctypes as c
from ctypes import wintypes as w
import math
import random
import sys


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
bind(user, "GetForegroundWindow", H)
bind(user, "RegisterRawInputDevices", I, P, U, U)
bind(user, "GetRawInputData", U, H, U, P, P, U)
bind(user, "GetClientRect", I, H, P)
bind(user, "ClientToScreen", I, H, P)
bind(user, "ClipCursor", I, P)
bind(user, "ShowCursor", I, I)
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


class LockedGame:
    def __init__(self, seed=42):
        self.rng = random.Random(seed)
        self.focused = False
        self.playing = False
        self.yaw = 0.0
        self.pitch = 0.0
        self.score = 0
        self.hit_flash = 0
        self.shot_flash = 0
        self.rel_count = 0
        self.targets = []
        for i in range(6):
            self.targets.append([i * 60.0 - 150.0, self.rng.uniform(-18.0, 18.0)])

    @property
    def locked(self):
        return self.focused and self.playing

    def on_focus(self):
        self.focused = True

    def on_blur(self):
        self.focused = False
        self.playing = False

    def on_pause(self):
        self.playing = False

    def on_click(self):
        if not self.focused:
            return
        if not self.playing:
            self.playing = True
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

    def on_raw(self, mouse):
        if not self.locked:
            return
        if mouse.usFlags & 1:
            return
        self.rel_count += 1
        self.yaw = (self.yaw + mouse.lLastX * 0.15) % 360.0
        self.pitch = max(-55.0, min(55.0, self.pitch - mouse.lLastY * 0.15))

    def tick(self):
        if self.hit_flash > 0:
            self.hit_flash -= 1
        if self.shot_flash > 0:
            self.shot_flash -= 1


def draw(dc, width, height, game, font_hud, font_big):
    brush = checked(gdi.GetStockObject(18))

    def box(x, y, wdt, hgt, color):
        if wdt <= 0 or hgt <= 0:
            return
        gdi.SetDCBrushColor(dc, color)
        checked(user.FillRect(dc, c.byref(w.RECT(x, y, x + wdt, y + hgt)), brush))

    hud_h = 84
    cy = hud_h + (height - hud_h) // 2
    cx = width // 2
    px_per_deg = width / 90.0
    horizon_y = int(cy + game.pitch * px_per_deg)
    horizon_y = max(hud_h, min(height, horizon_y))

    # 天空与地面
    box(0, hud_h, width, horizon_y - hud_h, 0x3A2618)
    box(0, horizon_y, width, height - horizon_y, 0x1E2820)
    box(0, horizon_y - 1, width, 3, 0x6AA888)

    # 360度方位竖线
    for deg in range(0, 360, 15):
        dyaw = wrap_angle(deg - game.yaw)
        if abs(dyaw) <= 50.0:
            x = int(cx + dyaw * px_per_deg)
            is_major = (deg % 45 == 0)
            box(x, hud_h, 2 if is_major else 1, height - hud_h, 0x5A4834 if is_major else 0x3C3024)

    # 俯仰横线
    for pdeg in range(-45, 50, 15):
        y = int(cy + (game.pitch - pdeg) * px_per_deg)
        if hud_h < y < height:
            box(0, y, width, 1, 0x3C3024)

    # 绘制靶子
    for tyaw, tpitch in game.targets:
        dyaw = wrap_angle(tyaw - game.yaw)
        dpitch = tpitch - game.pitch
        if abs(dyaw) <= 50.0 and abs(dpitch) <= 40.0:
            tx = int(cx + dyaw * px_per_deg)
            ty = int(cy - dpitch * px_per_deg)
            if ty > hud_h + 24:
                box(tx - 24, ty - 24, 48, 48, 0x3A3AD8)
                box(tx - 15, ty - 15, 30, 30, 0xF0F0F0)
                box(tx - 6, ty - 6, 12, 12, 0x2020EE)

    # 准星
    cross_color = 0x50FF70 if game.hit_flash > 0 else (0x40E0FF if game.shot_flash > 0 else 0xFFFFFF)
    box(cx - 14, cy - 1, 29, 3, cross_color)
    box(cx - 1, cy - 14, 3, 29, cross_color)

    # 顶部信息栏
    box(0, 0, width, hud_h, 0x261B14)
    gdi.SetBkMode(dc, 1)
    checked(gdi.SelectObject(dc, font_hud))
    status = "游戏中（已锁鼠标，远控应自动进游戏鼠标）" if game.locked else "已暂停（鼠标已释放，可正常点桌面）"
    line1 = f"【1. 方舟型 · 锁鼠标 3D 靶场】   状态：{status}   得分：{game.score}"
    line2 = "操作：点击画面开始锁鼠转视角并左键打靶  |  短按 Esc 暂停释放鼠标  |  Ctrl+Alt+Shift+Z 切回本机再点画面自动重捕"
    gdi.SetTextColor(dc, 0x90FF90 if game.locked else 0x80D8FF)
    checked(gdi.TextOutW(dc, 16, 12, line1, len(line1)))
    gdi.SetTextColor(dc, 0xEAEAEA)
    checked(gdi.TextOutW(dc, 16, 46, line2, len(line2)))

    # 暂停提示遮罩
    if not game.locked:
        bw, bh = 480, 110
        bx, by = cx - bw // 2, cy - bh // 2
        box(bx, by, bw, bh, 0x2A201A)
        box(bx, by, bw, 3, 0x60C8FF)
        box(bx, by + bh - 3, bw, 3, 0x60C8FF)
        checked(gdi.SelectObject(dc, font_big))
        gdi.SetTextColor(dc, 0xFFFFFF)
        msg1 = "点击画面开始游戏（自动锁定鼠标）"
        checked(gdi.TextOutW(dc, bx + 44, by + 24, msg1, len(msg1)))
        checked(gdi.SelectObject(dc, font_hud))
        gdi.SetTextColor(dc, 0xCCCCCC)
        msg2 = "游戏中短按 Esc 随时暂停并放开鼠标"
        checked(gdi.TextOutW(dc, bx + 98, by + 68, msg2, len(msg2)))


def paint(hwnd, game, font_hud, font_big):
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
        draw(buf, r.right, r.bottom, game, font_hud, font_big)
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
    g = LockedGame()
    g.on_focus()
    assert not g.locked
    g.on_click()
    assert g.locked
    g.on_raw(RAWMOUSE(lLastX=40, lLastY=-20))
    assert g.rel_count == 1 and g.yaw > 0 and g.pitch > 0
    g.on_raw(RAWMOUSE(usFlags=1, lLastX=5000, lLastY=5000))
    assert g.rel_count == 1
    g.on_pause()
    assert not g.locked
    g.on_click()
    assert g.locked
    g.on_blur()
    assert not g.locked
    print("PASS: test_game_locked self-test ok")


def run():
    try:
        set_dpi = bind(user, "SetProcessDpiAwarenessContext", I, P)
        set_dpi(c.c_void_p(-4))
    except AttributeError:
        pass

    game = LockedGame()
    clipped = hidden = False
    error = None

    def sync_cursor(hwnd):
        nonlocal clipped, hidden
        want = game.locked and hwnd is not None
        if want and not clipped:
            rect = w.RECT()
            checked(user.GetClientRect(hwnd, c.byref(rect)))
            origin = w.POINT()
            checked(user.ClientToScreen(hwnd, c.byref(origin)))
            if rect.right <= 0 or rect.bottom <= 0 or user.GetForegroundWindow() != hwnd:
                game.on_pause()
                want = False
            else:
                cx = origin.x + rect.right // 2
                cy = origin.y + (rect.bottom + 84) // 2
                bounds = w.RECT(cx, cy, cx + 1, cy + 1)
                checked(user.ClipCursor(c.byref(bounds)))
                clipped = True
        if hidden != want:
            user.ShowCursor(not want)
            hidden = want
        if clipped and not want:
            checked(user.ClipCursor(None))
            clipped = False

    @WNDPROC
    def proc(hwnd, msg, wp, lp):
        nonlocal error
        try:
            if msg == 0x000F:
                paint(hwnd, game, font_hud, font_big)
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
                game.on_focus()
            elif msg in (0x0008, 0x0010, 0x0002) or (msg == 0x001C and not wp):
                game.on_blur()
            elif msg in (0x0003, 0x0005, 0x0231):
                game.on_pause()
            elif msg == 0x0201:
                y = (lp >> 16) & 0xFFFF
                if game.locked or y >= 84:
                    game.on_click()
            elif msg == 0x0100 and wp == 0x1B and not (lp & (1 << 30)):
                game.on_pause()
            else:
                return user.DefWindowProcW(hwnd, msg, wp, lp)
            sync_cursor(hwnd)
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
    font_big = checked(create_font(-24, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, "Microsoft YaHei UI"))
    try:
        instance = checked(kernel.GetModuleHandleW(None))
        load_cursor = bind(user, "LoadCursorW", H, H, P)
        wc = WNDCLASS(proc=proc, instance=instance, cursor=checked(load_cursor(None, 32512)),
                      className="RcTestGameLocked")
        checked(user.RegisterClassW(c.byref(wc)))
        default_pos = -2147483648
        hwnd = checked(user.CreateWindowExW(0, wc.className, "测试游戏1：方舟型（锁鼠标 3D 靶场）",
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
        game.on_blur()
        sync_cursor(None)
        gdi.DeleteObject(font_hud)
        gdi.DeleteObject(font_big)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if c.sizeof(c.c_void_p) != 8:
        sys.exit("64-bit Python required")
    if parser.parse_args().self_test:
        self_test()
    else:
        run()

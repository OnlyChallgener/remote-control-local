"""Windows x64 game mouse probe. Run with --self-test for noninteractive checks."""

import argparse
import ctypes as c
from ctypes import wintypes as w
import sys


class RAWINPUTHEADER(c.Structure):
    _fields_ = [("dwType", w.DWORD), ("dwSize", w.DWORD),
                ("hDevice", w.HANDLE), ("wParam", w.WPARAM)]


class RAWMOUSE(c.Structure):
    # ulButtons is the DWORD member of the button flags/data union.
    _fields_ = [("usFlags", w.USHORT), ("ulButtons", w.ULONG),
                ("ulRawButtons", w.ULONG), ("lLastX", w.LONG),
                ("lLastY", w.LONG), ("ulExtraInformation", w.ULONG)]


class RAWINPUT(c.Structure):
    _fields_ = [("header", RAWINPUTHEADER), ("mouse", RAWMOUSE)]


class RAWINPUTDEVICE(c.Structure):
    _fields_ = [("usUsagePage", w.USHORT), ("usUsage", w.USHORT),
                ("dwFlags", w.DWORD), ("hwndTarget", w.HWND)]


class CURSORINFO(c.Structure):
    _fields_ = [("cbSize", w.DWORD), ("flags", w.DWORD),
                ("hCursor", w.HANDLE), ("ptScreenPos", w.POINT)]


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
bind(user, "GetClipCursor", I, P)
bind(user, "GetCursorInfo", I, P)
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


class View:
    def __init__(self):
        self.mode = "A"
        self.focused = self.playing = self.hide_b = False
        self.count = self.absolute = 0
        self.dx = self.dy = self.x = self.y = 0

    @property
    def clipped(self):
        return self.focused and self.mode == "A" and self.playing

    @property
    def hidden(self):
        return self.clipped or (self.focused and self.mode == "B" and self.hide_b)

    def event(self, action):
        if action in ("A", "B"):
            self.mode = action
            self.playing = self.hide_b = False
        elif action == "focus":
            self.focused = True
        elif action == "blur":
            self.focused = self.playing = self.hide_b = False
        elif action == "click" and self.focused and self.mode == "A":
            self.playing = True
        elif action == "pause":
            self.playing = self.hide_b = False
        elif action == "hide" and self.focused and self.mode == "B":
            self.hide_b = not self.hide_b

    def raw(self, mouse):
        if not self.focused:
            return
        self.count += 1
        if mouse.usFlags & 1:  # MOUSE_MOVE_ABSOLUTE is not a relative delta.
            self.absolute += 1
            return
        self.dx, self.dy = mouse.lLastX, mouse.lLastY
        if self.mode == "B" or self.playing:
            self.x += self.dx
            self.y += self.dy


def self_test():
    layouts = [
        (RAWINPUTHEADER, 24, 8, [0, 4, 8, 16]),
        (RAWMOUSE, 24, 4, [0, 4, 8, 12, 16, 20]),
        (RAWINPUT, 48, 8, [0, 24]),
        (RAWINPUTDEVICE, 16, 8, [0, 2, 4, 8]),
        (w.RECT, 16, 4, [0, 4, 8, 12]),
        (w.POINT, 8, 4, [0, 4]),
    ]
    for cls, size, align, offsets in layouts:
        actual = c.sizeof(cls), c.alignment(cls), [getattr(cls, k).offset for k, _ in cls._fields_]
        if actual != (size, align, offsets):
            raise AssertionError((cls.__name__, actual, (size, align, offsets)))

    v = View()
    delta = RAWMOUSE(lLastX=57, lLastY=-13)
    v.event("focus")
    v.raw(delta)
    if v.clipped or v.hidden or v.x or v.y:
        raise AssertionError("A starts paused")
    v.event("click")
    for _ in range(100):
        v.raw(delta)
    if not (v.clipped and v.hidden and (v.x, v.y) == (5700, -1300)):
        raise AssertionError("A capture / unbounded movement")
    v.event("pause")
    v.raw(delta)
    if v.clipped or v.hidden or v.x != 5700:
        raise AssertionError("Esc must release and pause")
    v.event("click")
    if not v.clipped:
        raise AssertionError("click resumes A")
    v.event("blur")
    v.raw(delta)
    v.event("focus")
    if v.count != 102 or v.clipped or v.hidden:
        raise AssertionError("focus return must not capture A")
    v.event("click")
    v.event("B")
    if v.clipped or v.hidden:
        raise AssertionError("switching to B must release A")
    v.event("hide")
    v.raw(RAWMOUSE(usFlags=1, lLastX=65535, lLastY=32768))
    v.raw(RAWMOUSE(lLastX=-17, lLastY=29))
    if (v.clipped, v.hidden, v.count, v.absolute, v.x, v.y) != (False, True, 104, 1, 5683, -1271):
        raise AssertionError("B must integrate only relative motion without clipping")
    v.event("hide")
    if v.hidden:
        raise AssertionError("H must toggle visibility")
    v.event("hide")
    v.event("blur")
    if v.hidden or v.clipped:
        raise AssertionError("B focus loss")
    print("PASS: 6 Win64 layouts (size, alignment, offsets); A/B capture, Esc, focus, H,"
          " relative integration and absolute exclusion. No GUI or cursor calls.")


def draw(dc, width, height, view):
    brush = checked(gdi.GetStockObject(18))  # DC_BRUSH

    def box(x, y, wdt, hgt, color):
        gdi.SetDCBrushColor(dc, color)
        checked(user.FillRect(dc, c.byref(w.RECT(x, y, x + wdt, y + hgt)), brush))

    # COLORREF uses 0x00BBGGRR. Track unbounded counts; wrap the grid, not the view.
    box(0, 0, width, height, 0x241912)
    cx, cy = width // 2, (height + 100) // 2
    for x in range((cx - view.x) % 64, width, 64):
        box(x, 0, 1, height, 0x493B2A)
    for y in range((cy - view.y) % 64, height, 64):
        box(0, y, width, 1, 0x493B2A)
    for x in range((cx - view.x) % 320, width, 320):
        box(x, 0, 2, height, 0x776043)
    for y in range((cy - view.y) % 320, height, 320):
        box(0, y, width, 2, 0x776043)
    box(cx - 15, cy, 31, 2, 0x70E2FF)
    box(cx, cy - 15, 2, 31, 0x70E2FF)

    rect, info = w.RECT(), CURSORINFO(c.sizeof(CURSORINFO))
    checked(user.GetClipCursor(c.byref(rect)))
    checked(user.GetCursorInfo(c.byref(info)))
    cursor = "可见" if info.flags & 1 else "已隐藏"
    mode = "A  方舟型 / 锁定" if view.mode == "A" else "B  窗口型 / 不锁定"
    if not view.focused:
        status = "失焦 · 已释放"
    elif view.mode == "B":
        status = "接收 Raw Input"
    else:
        status = "捕获中" if view.clipped else "暂停菜单 · 点击画布开始或恢复"
    rows = [
        f"{mode}     {status}     光标：{cursor}",
        f"ClipCursor  ({rect.left}, {rect.top}) → ({rect.right}, {rect.bottom})",
        f"Raw Input  {view.count}     上次相对 dx / dy  {view.dx} / {view.dy}     ABSOLUTE  {view.absolute}",
        f"Yaw  {view.x / 8:+.2f}°     Pitch  {-view.y / 8:+.2f}°",
        "F1  锁定模式     F2  窗口模式     Esc  暂停 A / 显示光标     H  切换 B 光标     Alt+F4  退出",
    ]
    box(0, 0, width, 152, 0x322319)
    gdi.SetBkMode(dc, 1)  # TRANSPARENT
    for i, line in enumerate(rows):
        gdi.SetTextColor(dc, 0x9BF8AC if i == 0 else 0xF9E6D6)
        checked(gdi.TextOutW(dc, 16, 10 + i * 28, line, len(line)))


def paint(hwnd, view, font):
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
        checked(gdi.SelectObject(buf, font))
        draw(buf, r.right, r.bottom, view)
        checked(gdi.BitBlt(screen, 0, 0, r.right, r.bottom, buf, 0, 0, 0x00CC0020))
    finally:
        if old:
            gdi.SelectObject(buf, old)
        if buf:
            gdi.DeleteDC(buf)
        if bitmap:
            gdi.DeleteObject(bitmap)
        user.EndPaint(hwnd, c.byref(ps))


def run():
    view = View()
    clipped = hidden = False
    error = None

    def sync_cursor(hwnd):
        nonlocal clipped, hidden
        if view.clipped and not clipped:
            rect = w.RECT()
            checked(user.GetClientRect(hwnd, c.byref(rect)))
            origin = w.POINT()
            checked(user.ClientToScreen(hwnd, c.byref(origin)))
            if rect.right <= 0 or rect.bottom <= 0 or user.GetForegroundWindow() != hwnd:
                view.event("pause")
            else:
                cx = origin.x + rect.right // 2
                cy = origin.y + (rect.bottom + 152) // 2
                bounds = w.RECT(cx, cy, cx + 1, cy + 1)
                checked(user.ClipCursor(c.byref(bounds)))
                clipped = True
        # Undo only our own ShowCursor decrement and ClipCursor restriction.
        if hidden != view.hidden:
            user.ShowCursor(not view.hidden)
            hidden = view.hidden
        if clipped and not view.clipped:
            checked(user.ClipCursor(None))
            clipped = False

    @WNDPROC
    def proc(hwnd, msg, wp, lp):
        nonlocal error
        try:
            if msg == 0x000F:  # WM_PAINT
                paint(hwnd, view, font)
                return 0
            if msg == 0x0113:  # WM_TIMER: update measured cursor state even without input
                checked(user.InvalidateRect(hwnd, None, False))
                return 0
            if msg == 0x00FF:  # WM_INPUT, foreground registration only
                try:
                    data = RAWINPUT()
                    size = U(c.sizeof(data))
                    n = user.GetRawInputData(lp, 0x10000003, c.byref(data),
                                             c.byref(size), c.sizeof(RAWINPUTHEADER))
                    if n == 0xFFFFFFFF:
                        raise c.WinError(c.get_last_error())
                    if n < c.sizeof(data) or data.header.dwType != 0:
                        raise RuntimeError(f"Invalid raw mouse packet: {n} bytes")
                    view.raw(data.mouse)
                finally:
                    # Required system cleanup for foreground RIM_INPUT packets.
                    result = user.DefWindowProcW(hwnd, msg, wp, lp)
                return result
            if msg == 0x0007:  # WM_SETFOCUS
                view.event("focus")
            elif msg in (0x0008, 0x0010, 0x0002) or (msg == 0x001C and not wp):
                # WM_KILLFOCUS / WM_CLOSE / WM_DESTROY / WM_ACTIVATEAPP(false)
                view.event("blur")
            elif msg in (0x0003, 0x0005, 0x0231):  # move, resize, enter move/size
                view.event("pause")
            elif msg == 0x0201 and (lp >> 16 & 0xffff) >= 152:
                view.event("click")
            elif msg == 0x0100 and not (lp & (1 << 30)):  # WM_KEYDOWN, no repeat
                action = {0x70: "A", 0x71: "B", 0x1B: "pause", ord("H"): "hide"}.get(wp)
                if action:
                    view.event(action)
            else:
                return user.DefWindowProcW(hwnd, msg, wp, lp)
            sync_cursor(hwnd)
            if msg == 0x0002:
                user.PostQuitMessage(0)
                return 0
            return user.DefWindowProcW(hwnd, msg, wp, lp)
        except BaseException as exc:
            # ctypes callbacks cannot propagate exceptions through DispatchMessage.
            error = exc
            user.PostQuitMessage(1)
            return 0

    try:
        set_dpi = bind(user, "SetProcessDpiAwarenessContext", I, P)
        set_dpi(c.c_void_p(-4))  # DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
    except AttributeError:
        pass
    create_font = bind(gdi, "CreateFontW", H, I, I, I, I, I, U, U, U, U, U, U, U, U, S)
    font = checked(create_font(-19, 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, "Microsoft YaHei UI"))
    try:
        instance = checked(kernel.GetModuleHandleW(None))
        load_cursor = bind(user, "LoadCursorW", H, H, P)
        wc = WNDCLASS(proc=proc, instance=instance, cursor=checked(load_cursor(None, 32512)),
                      className="RcGameMouseTest")
        checked(user.RegisterClassW(c.byref(wc)))
        default_pos = -2147483648  # CW_USEDEFAULT for both; y=0 here would mean SW_HIDE.
        hwnd = checked(user.CreateWindowExW(0, wc.className, "游戏鼠标测试  |  Raw Input",
                                           0x10CF0000, default_pos, default_pos, 1000, 640,
                                           None, None, instance, None))
        device = RAWINPUTDEVICE(1, 2, 0, hwnd)  # Generic Desktop / Mouse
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
        view.event("blur")
        sync_cursor(None)
        gdi.DeleteObject(font)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="check ABI and state without opening a window")
    if c.sizeof(c.c_void_p) != 8:
        sys.exit("64-bit Python required")
    if parser.parse_args().self_test:
        self_test()
    else:
        run()

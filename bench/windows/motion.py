import ctypes as c
from ctypes import wintypes as w
import sys
import time
from pathlib import Path


user = c.WinDLL('user32', use_last_error=True)
gdi = c.WinDLL('gdi32', use_last_error=True)
dwm = c.WinDLL('dwmapi', use_last_error=True)
kernel = c.WinDLL('kernel32', use_last_error=True)
callback = c.WINFUNCTYPE(w.LPARAM, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class WindowClass(c.Structure):
    _fields_ = [('style', w.UINT), ('proc', callback), ('cls_extra', c.c_int),
                ('win_extra', c.c_int), ('instance', w.HINSTANCE), ('icon', w.HICON),
                ('cursor', w.HANDLE), ('background', w.HBRUSH), ('menu', w.LPCWSTR),
                ('name', w.LPCWSTR)]


def function(dll, name, result, *args):
    fn = getattr(dll, name)
    fn.restype = result
    fn.argtypes = args
    return fn


default = function(user, 'DefWindowProcW', w.LPARAM, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
register = function(user, 'RegisterClassW', w.ATOM, c.POINTER(WindowClass))
module_handle = function(kernel, 'GetModuleHandleW', w.HMODULE, w.LPCWSTR)
create = function(user, 'CreateWindowExW', w.HWND, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD,
                  c.c_int, c.c_int, c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, w.LPVOID)
position = function(user, 'SetWindowPos', w.BOOL, w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT)
metrics = function(user, 'GetSystemMetrics', c.c_int, c.c_int)
get_dc = function(user, 'GetDC', w.HDC, w.HWND)
fill = function(user, 'FillRect', c.c_int, w.HDC, c.POINTER(w.RECT), w.HBRUSH)
brush = function(gdi, 'CreateSolidBrush', w.HBRUSH, w.DWORD)
compatible_dc = function(gdi, 'CreateCompatibleDC', w.HDC, w.HDC)
bitmap = function(gdi, 'CreateCompatibleBitmap', w.HBITMAP, w.HDC, c.c_int, c.c_int)
select = function(gdi, 'SelectObject', w.HGDIOBJ, w.HDC, w.HGDIOBJ)
blit = function(gdi, 'BitBlt', w.BOOL, w.HDC, c.c_int, c.c_int, c.c_int, c.c_int,
                w.HDC, c.c_int, c.c_int, w.DWORD)
flush_gdi = function(gdi, 'GdiFlush', w.BOOL)
flush_dwm = function(dwm, 'DwmFlush', c.c_int)
peek = function(user, 'PeekMessageW', w.BOOL, c.POINTER(w.MSG), w.HWND, w.UINT, w.UINT, w.UINT)
dispatch = function(user, 'DispatchMessageW', w.LPARAM, c.POINTER(w.MSG))


class BitmapInfo(c.Structure):
    _fields_ = [('size', w.DWORD), ('width', w.LONG), ('height', w.LONG),
                ('planes', w.WORD), ('bits', w.WORD), ('compression', w.DWORD),
                ('size_image', w.DWORD), ('x_ppm', w.LONG), ('y_ppm', w.LONG),
                ('used', w.DWORD), ('important', w.DWORD)]


upload_dib = function(gdi, 'SetDIBitsToDevice', c.c_int, w.HDC, c.c_int, c.c_int,
                      w.DWORD, w.DWORD, c.c_int, c.c_int, w.UINT, w.UINT,
                      c.c_void_p, c.POINTER(BitmapInfo), w.UINT)


@callback
def wndproc(hwnd, msg, wp, lp):
    return default(hwnd, msg, wp, lp)


# Supply physical coordinates on systems with desktop scaling.
user.SetProcessDPIAware()
width, height = 960, 400
duration_ns = int(sys.argv[2]) * 1_000_000_000 if len(sys.argv) > 2 else 26_000_000_000
if '--fullscreen' in sys.argv:
    width, height = metrics(0), metrics(1)
if '--windowed-foreground' in sys.argv:
    # Even behind another window, a screen-sized topmost HWND can put the
    # shell in QUNS_BUSY. Two tiled windows keep personal content covered.
    height = metrics(1) - 96
class_name = 'ClipFlowNativeMotion'
instance = module_handle(None)
klass = WindowClass(proc=wndproc, instance=instance, name=class_name)
if not register(c.byref(klass)):
    raise c.WinError(c.get_last_error())
hwnd = create(0x8, class_name, 'ClipFlow-motion-source', 0x80000000,
              0, 0, width, height, None, None, instance, None)
if not hwnd or not position(hwnd, -1, 0, 0, width, height, 0x40):
    raise c.WinError(c.get_last_error())

if '--windowed-foreground' in sys.argv:
    strip = create(0x8, class_name, 'ClipFlow notification backdrop', 0x80000000,
                   0, height, width, 96, None, None, instance, None)
    if not strip or not position(strip, -1, 0, height, width, 96, 0x40):
        raise c.WinError(c.get_last_error())
    strip_dc = get_dc(strip)
    strip_brush = brush(0)
    strip_rect = w.RECT(0, 0, width, 96)
    fill(strip_dc, c.byref(strip_rect), strip_brush)
    notice_host = create(0x8, class_name, 'ClipFlow notification test', 0x00CF0000,
                         40, 150, 360, 120, None, None, instance, None)
    if not notice_host or not position(notice_host, -1, 40, 150, 360, 120, 0x40):
        raise c.WinError(c.get_last_error())

window_dc = get_dc(hwnd)
back = compatible_dc(window_dc)
surface = bitmap(window_dc, width, height)
select(back, surface)
black, white = brush(0), brush(0xFFFFFF)
colors = [brush(rgb) for rgb in (0xE43D30, 0x30CD85, 0x274EE4, 0x18CAE7)]
whole = w.RECT(0, 0, width, height)
marker = w.RECT(660, 24, 704, 88)
bits = [w.RECT(16 + i * 39, 24, 50 + i * 39, 88) for i in range(16)]
message = w.MSG()

# In the sustained bitrate test, preserve the three measured bar rows and A/V
# marker while adding a reproducible high-entropy patch to the lower band.
textures = []
if '--detail' in sys.argv:
    import random
    prng = random.Random(410)
    texture_width, texture_height = 768, 200
    info = BitmapInfo(size=c.sizeof(BitmapInfo), width=texture_width, height=-texture_height,
                      planes=1, bits=32)
    textures = [c.create_string_buffer(prng.randbytes(texture_width*texture_height*4)) for _ in range(32)]

tone_test = '--audio' in sys.argv
if tone_test:
    import array
    import math
    import wave
    import winsound
    # Low-level two-tone markers beside a visible flash. The playback device
    # actually goes idle between pulses, exercising loopback discontinuities.
    tone_file = Path(sys.argv[1]).with_name("sync-tone.wav")
    with wave.open(str(tone_file), "wb") as wav:
        wav.setparams((1, 2, 48000, 0, "NONE", "not compressed"))
        wav.writeframes(array.array("h", (int(260 * (math.sin(2 * math.pi * 750 * i / 48000)
            + math.sin(2 * math.pi * 1350 * i / 48000))
            * min(1, i / 480, (57599-i) / 480)) for i in range(57600))).tobytes())
    flash = w.RECT(width - 96, height - 96, width - 32, height - 32)
    last_pulse = -1

with open(sys.argv[1], 'w', buffering=1) as log:
    log.write('frame,present_ns\n')
    start = time.perf_counter_ns()
    frame = 0
    while time.perf_counter_ns() - start < duration_ns:
        while peek(c.byref(message), None, 0, 0, 1):
            dispatch(c.byref(message))
        fill(back, c.byref(whole), black)
        fill(back, c.byref(marker), white)
        for i, rect in enumerate(bits):
            if frame & (1 << i):
                fill(back, c.byref(rect), white)
        for i, color in enumerate(colors):
            block_width = max(140, width // 7)
            block_height = (height - 124) // 5
            x = (frame * (9 + 2 * i) + (170 * i)) % (width - block_width)
            y = 124 + (height - 124) * i // 4
            motion = w.RECT(x, y, x + block_width, y + block_height)
            fill(back, c.byref(motion), color)
        if textures:
            uploaded = upload_dib(back, width // 3, height - 320, texture_width, texture_height,
                                  0, 0, 0, texture_height, textures[frame % len(textures)], c.byref(info), 0)
            if uploaded != texture_height:
                raise RuntimeError(f'GDI texture upload returned {uploaded} scan lines')
        if tone_test:
            elapsed = (time.perf_counter_ns() - start) / 1e9
            pulse, phase = divmod(elapsed, 20)
            if 2 <= phase < 3.2:
                fill(back, c.byref(flash), white)
                if last_pulse != pulse:
                    winsound.PlaySound(str(tone_file), winsound.SND_FILENAME | winsound.SND_ASYNC)
                    last_pulse = pulse
        if not blit(window_dc, 0, 0, width, height, back, 0, 0, 0x00CC0020):
            raise c.WinError(c.get_last_error())
        flush_gdi()
        if flush_dwm() != 0:
            raise RuntimeError('DwmFlush failed')
        log.write(f'{frame},{time.perf_counter_ns()}\n')
        frame += 1

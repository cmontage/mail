#!/usr/bin/env python3
"""Runs the probe's variants and photographs each window active and inactive.

Mica shows the wallpaper through a tint while its window is active and a plain
color while it is not, so a transparent column that differs between the two
photographs, or that varies from left to right over a wallpaper of color
fields, shows a live backdrop.

Usage: python capture.py OUT_DIR PROBE_EXE
"""
import ctypes
import json
import platform
import subprocess
import sys
import time
import winreg
from ctypes import wintypes
from pathlib import Path

import numpy as np
from PIL import Image, ImageGrab

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi")
user32.SetProcessDpiAwarenessContext.argtypes = [wintypes.HANDLE]
user32.SetProcessDpiAwarenessContext.restype = wintypes.BOOL
user32.SetProcessDpiAwarenessContext(wintypes.HANDLE(-4))
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user32.ClientToScreen.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.POINT)]
user32.GetForegroundWindow.restype = wintypes.HWND
user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
user32.mouse_event.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD,
                               ctypes.c_void_p]
user32.SystemParametersInfoW.argtypes = [wintypes.UINT, wintypes.UINT, ctypes.c_void_p,
                                         wintypes.UINT]
user32.SystemParametersInfoW.restype = wintypes.BOOL
user32.SendMessageTimeoutW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM,
                                       wintypes.LPCWSTR, wintypes.UINT, wintypes.UINT,
                                       ctypes.POINTER(ctypes.c_size_t)]
user32.GetSystemMetrics.argtypes = [ctypes.c_int]
user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
dwmapi.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p,
                                         wintypes.DWORD]
dwmapi.DwmGetWindowAttribute.restype = ctypes.c_long
dwmapi.DwmIsCompositionEnabled.argtypes = [ctypes.POINTER(wintypes.BOOL)]

PERSONALIZE = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
VARIANTS = [
    # As Slint's windows are: winit asks for blur behind, and the redirection bitmap is
    # cleared to transparent black.
    ("mica-light", ["--blur-behind", "--erase-black", "--backdrop", "mica"]),
    ("tabbed-light", ["--blur-behind", "--erase-black", "--backdrop", "tabbed"]),
    ("tabbed-dark", ["--blur-behind", "--erase-black", "--backdrop", "tabbed", "--dark"]),
    ("unset", ["--blur-behind", "--erase-black"]),
]


def registry_value(root, key, name):
    try:
        with winreg.OpenKey(root, key) as handle:
            return winreg.QueryValueEx(handle, name)[0]
    except OSError:
        return None


def system_facts():
    version = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
    composition = wintypes.BOOL()
    dwmapi.DwmIsCompositionEnabled(ctypes.byref(composition))
    return {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "product": registry_value(winreg.HKEY_LOCAL_MACHINE, version, "ProductName"),
        "display_version": registry_value(winreg.HKEY_LOCAL_MACHINE, version, "DisplayVersion"),
        "build": registry_value(winreg.HKEY_LOCAL_MACHINE, version, "CurrentBuildNumber"),
        "revision": registry_value(winreg.HKEY_LOCAL_MACHINE, version, "UBR"),
        "transparency": registry_value(winreg.HKEY_CURRENT_USER, PERSONALIZE,
                                       "EnableTransparency"),
        "apps_light": registry_value(winreg.HKEY_CURRENT_USER, PERSONALIZE, "AppsUseLightTheme"),
        "force_effect_mode": registry_value(winreg.HKEY_LOCAL_MACHINE,
                                            r"SOFTWARE\Microsoft\Windows\Dwm", "ForceEffectMode"),
        "composition": bool(composition.value),
        "high_contrast": bool(high_contrast().dwFlags & 0x1),
        "remote_session": bool(user32.GetSystemMetrics(0x1000)),
        "screen": [user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)],
    }


class HIGHCONTRASTW(ctypes.Structure):
    _fields_ = [("cbSize", wintypes.UINT), ("dwFlags", wintypes.DWORD),
                ("lpszDefaultScheme", wintypes.LPWSTR)]


def set_transparency(on):
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, PERSONALIZE) as handle:
        winreg.SetValueEx(handle, "EnableTransparency", 0, winreg.REG_DWORD, int(on))
    result = ctypes.c_size_t()
    # WM_SETTINGCHANGE to every top-level window, more than once, as Settings sends it.
    for _ in range(2):
        user32.SendMessageTimeoutW(wintypes.HWND(0xFFFF), 0x001A, 0, "ImmersiveColorSet",
                                   0x0002, 2000, ctypes.byref(result))
        time.sleep(0.5)


def high_contrast():
    state = HIGHCONTRASTW(cbSize=ctypes.sizeof(HIGHCONTRASTW))
    # SPI_GETHIGHCONTRAST
    user32.SystemParametersInfoW(0x0042, state.cbSize, ctypes.byref(state), 0)
    return state


def set_high_contrast(on):
    state = high_contrast()
    # HCF_HIGHCONTRASTON
    state.dwFlags = state.dwFlags | 0x1 if on else state.dwFlags & ~0x1
    # SPI_SETHIGHCONTRAST, written to the profile and announced.
    return bool(user32.SystemParametersInfoW(0x0043, state.cbSize, ctypes.byref(state), 3))


def set_wallpaper(out):
    width, height = user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)
    # Fields of color that a heavy blur still tells apart from left to right.
    ramp = np.linspace(0.0, 1.0, width)
    red = np.clip(1.0 - 2.0 * ramp, 0.0, 1.0)
    blue = np.clip(2.0 * ramp - 1.0, 0.0, 1.0)
    green = 1.0 - red - blue
    row = np.stack([red, green, blue], axis=1)
    pixels = np.broadcast_to((row * 255).astype(np.uint8), (height, width, 3))
    path = (out / "wallpaper.bmp").resolve()
    Image.fromarray(np.ascontiguousarray(pixels)).save(path)
    # SPI_SETDESKWALLPAPER, written to the profile and announced.
    return bool(user32.SystemParametersInfoW(20, 0, str(path), 3))


def find_window(title, seconds=6.0):
    end = time.time() + seconds
    while time.time() < end:
        hwnd = user32.FindWindowW(None, title)
        if hwnd:
            return hwnd
        time.sleep(0.1)
    return None


def client_on_screen(hwnd):
    rect = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(rect))
    origin = wintypes.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(origin))
    return origin.x, origin.y, rect.right - rect.left, rect.bottom - rect.top


def frame_on_screen(hwnd):
    rect = wintypes.RECT()
    # DWMWA_EXTENDED_FRAME_BOUNDS
    dwmapi.DwmGetWindowAttribute(hwnd, 9, ctypes.byref(rect), ctypes.sizeof(rect))
    return rect.left, rect.top, rect.right, rect.bottom


def foreground_title():
    hwnd = user32.GetForegroundWindow()
    buffer = ctypes.create_unicode_buffer(200)
    user32.GetWindowTextW(hwnd, buffer, 200)
    return buffer.value


def foreground_facts():
    hwnd = user32.GetForegroundWindow()
    name = ctypes.create_unicode_buffer(200)
    user32.GetClassNameW(hwnd, name, 200)
    process = wintypes.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(process))
    listing = subprocess.run(["tasklist", "/FI", f"PID eq {process.value}", "/FO", "CSV", "/NH"],
                             capture_output=True, text=True).stdout.strip()
    return {"title": foreground_title(), "class": name.value,
            "process": listing.split(",")[0].strip('"') if listing else ""}


def leave_first_run_page(out):
    """A new Windows 11 profile opens on a page of privacy choices that covers the screen.

    Its button to go on is at the bottom right. Press it until another window is in front."""
    seen = []
    width, height = user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)
    for attempt in range(8):
        facts = foreground_facts()
        seen.append(facts)
        if facts["process"].lower() not in ("wwahost.exe", "cloudexperiencehostbroker.exe",
                                            "applicationframehost.exe"):
            break
        click(int(width * 0.847), int(height * 0.854))
        time.sleep(3.0)
        ImageGrab.grab(all_screens=True).save(out / f"first-run-{attempt}.png")
    return seen


def click(x, y):
    user32.SetCursorPos(x, y)
    user32.mouse_event(0x0002, 0, 0, 0, None)
    user32.mouse_event(0x0004, 0, 0, 0, None)


def column(image, origin, client, start, end):
    """Mean and spread of a column of the client area, as fractions of its width."""
    x, y, width, height = client
    left = x - origin[0] + int(width * start)
    right = x - origin[0] + int(width * end)
    top = y - origin[1] + int(height * 0.15)
    bottom = y - origin[1] + int(height * 0.9)
    region = np.asarray(image.convert("RGB"), dtype=np.float64)[top:bottom, left:right]
    if region.size == 0:
        return None
    columns = region.mean(axis=0)
    return {
        "mean": [round(v, 1) for v in region.reshape(-1, 3).mean(axis=0)],
        # How far the column's left edge is from its right edge, per channel.
        "left_to_right": [round(v, 1) for v in (columns[-1] - columns[0])],
        "spread": [round(v, 2) for v in region.reshape(-1, 3).std(axis=0)],
    }


def photograph(hwnd, path):
    left, top, right, bottom = frame_on_screen(hwnd)
    box = (max(left - 8, 0), max(top - 8, 0), right + 8, bottom + 8)
    image = ImageGrab.grab(bbox=box, all_screens=True)
    image.save(path)
    client = client_on_screen(hwnd)
    return {
        "transparent": column(image, box, client, 0.04, 0.21),
        "layer": column(image, box, client, 0.29, 0.46),
        "content": column(image, box, client, 0.54, 0.71),
    }


def run(out, exe, name, arguments):
    # An opaque window behind the probe's clear column: its blue shows there if Windows
    # draws nothing behind the probe's window.
    backing = subprocess.Popen([exe, "--title", "probe backing", "--mode", "hwnd", "--rect",
                                "-500,150,700,250", "--seconds", "40"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    find_window("probe backing")
    time.sleep(0.8)
    try:
        return run_over(out, exe, name, arguments)
    finally:
        backing.kill()


def run_over(out, exe, name, arguments):
    title = f"probe {name}"
    main = subprocess.Popen([exe, "--title", title, "--seconds", "30", *arguments],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    record = {"name": name, "arguments": arguments}
    hwnd = find_window(title)
    if not hwnd:
        main.kill()
        record["error"] = "no window"
        record["output"] = main.communicate()[0].splitlines()
        return record
    time.sleep(1.5)
    x, y, width, height = client_on_screen(hwnd)
    click(x + int(width * 0.87), y + height // 2)
    time.sleep(1.5)
    record["foreground_active"] = foreground_title()
    record["active"] = photograph(hwnd, out / f"{name}-active.png")

    decoy = subprocess.Popen([exe, "--title", "probe decoy", "--mode", "hwnd", "--rect",
                              "760,520,250,200", "--seconds", "30"],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    other = find_window("probe decoy")
    if other:
        time.sleep(1.0)
        dx, dy, dwidth, dheight = client_on_screen(other)
        click(dx + dwidth // 2, dy + dheight // 2)
        time.sleep(1.5)
    record["foreground_inactive"] = foreground_title()
    record["inactive"] = photograph(hwnd, out / f"{name}-inactive.png")
    decoy.kill()
    main.kill()
    record["output"] = main.communicate()[0].splitlines()
    time.sleep(0.5)
    return record


def main():
    out = Path(sys.argv[1])
    exe = str(Path(sys.argv[2]).resolve())
    out.mkdir(parents=True, exist_ok=True)
    facts = {"before": system_facts()}
    ImageGrab.grab(all_screens=True).save(out / "desktop-at-start.png")
    facts["first_run"] = leave_first_run_page(out)
    set_transparency(True)
    facts["wallpaper_set"] = set_wallpaper(out)
    time.sleep(3.0)
    facts["after"] = system_facts()
    ImageGrab.grab(all_screens=True).save(out / "desktop.png")
    print(json.dumps(facts, indent=1))
    records = []

    def section(prefix):
        for name, arguments in VARIANTS:
            record = run(out, exe, f"{prefix}-{name}", arguments)
            records.append(record)
            print(json.dumps(record))
            sys.stdout.flush()

    try:
        section("normal")
        # Windows' own switch for its materials.
        set_transparency(False)
        time.sleep(4.0)
        facts["without_transparency"] = system_facts()
        section("notransparency")
        set_transparency(True)
        time.sleep(4.0)
        # A contrast theme.
        try:
            facts["contrast_set"] = set_high_contrast(True)
            time.sleep(12.0)
            facts["contrast"] = system_facts()
            ImageGrab.grab(all_screens=True).save(out / "desktop-contrast.png")
            section("contrast")
        finally:
            facts["contrast_unset"] = set_high_contrast(False)
            time.sleep(8.0)
    finally:
        (out / "results.json").write_text(
            json.dumps({"facts": facts, "variants": records}, indent=1), encoding="utf-8")
        ImageGrab.grab(all_screens=True).save(out / "desktop-after.png")


if __name__ == "__main__":
    main()

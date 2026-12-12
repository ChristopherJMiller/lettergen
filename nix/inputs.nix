{ pkgs, ... }:

{
  # Needed to compile.
  buildInputs = with pkgs; [
    pkg-config
  ];

  # Loaded at runtime with dlopen by eframe (winit windowing + wgpu rendering) and rfd, so they are
  # added to the binary's rpath / the dev shell's LD_LIBRARY_PATH rather than linked.
  runtimeInputs = with pkgs; [
    # Wayland
    wayland
    libxkbcommon
    # X11 fallback
    libx11
    libxcursor
    libxi
    libxrandr
    # File dialogs: rfd talks to xdg-desktop-portal over D-Bus
    dbus
    # Graphics: Vulkan, with OpenGL as the fallback
    vulkan-loader
    libGL
  ];
}

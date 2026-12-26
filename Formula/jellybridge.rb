class Jellybridge < Formula
  desc "Native desktop client for Jellyfin with an integrated mpv player"
  homepage "https://jellybridge.oddbench.co"
  url "https://github.com/oddbench-co/jellybridge/releases/download/v0.1.0/jellybridge-0.1.0-x86_64.tar.gz"
  version "0.1.0"
  sha256 "241f15b98ef2631c25f74fcd221d9cdeba14874944baa82fda48fb0ea942cd30"
  license "GPL-3.0-or-later"

  depends_on arch: :x86_64
  depends_on :linux

  def install
    # Keep the executable and its private libraries in their release layout.
    libexec.install "usr/bin", "usr/lib"
    bin.install_symlink libexec/"bin/jellybridge"
    share.install Dir["usr/share/*"]
    inreplace share/"applications/co.oddbench.JellyBridge.desktop",
              "Exec=jellybridge", "Exec=#{opt_bin}/jellybridge"
  end

  def caveats
    <<~EOS
      JellyBridge requires a Linux desktop with glibc 2.35 or later, OpenGL,
      X11 or Wayland, and the system audio and font libraries. X11 needs
      libxkbcommon-x11. Check the player libraries with
        ldd #{opt_libexec}/lib/jellybridge/lib/libmpv.so.2
    EOS
  end

  test do
    assert_predicate bin/"jellybridge", :executable?
    assert_path_exists libexec/"lib/jellybridge/lib/libmpv.so.2"
    assert_match "GPL-3.0-or-later", (share/"metainfo/co.oddbench.JellyBridge.metainfo.xml").read
  end
end

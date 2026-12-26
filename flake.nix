{
  description = "JellyBridge for x86-64 Linux";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs = { nixpkgs, ... }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      jellybridge = pkgs.stdenvNoCC.mkDerivation {
        pname = "jellybridge";
        version = "0.1.0";
        src = ./apt/jellybridge_0.1.0-2_amd64.deb;
        nativeBuildInputs = [ pkgs.dpkg pkgs.autoPatchelfHook ];
        buildInputs = with pkgs; [
          stdenv.cc.cc.lib alsa-lib fontconfig freetype fribidi harfbuzz
          lcms2 libdrm libglvnd libpulseaudio zlib
        ];
        # The window system and graphics backends are loaded at runtime.
        runtimeDependencies = with pkgs; [
          libglvnd libxkbcommon wayland libx11 libxcursor libxi libxrandr
        ];
        unpackPhase = "dpkg-deb -x $src .";
        installPhase = ''
          mkdir -p "$out"
          cp -a usr/. "$out/"
          addAutoPatchelfSearchPath "$out/lib/jellybridge/lib"
        '';
        meta = {
          description = "Open source Jellyfin desktop client with an integrated mpv player";
          homepage = "https://jellybridge.oddbench.co";
          license = pkgs.lib.licenses.gpl3Plus;
          platforms = [ system ];
          mainProgram = "jellybridge";
        };
      };
    in {
      packages.${system} = { inherit jellybridge; default = jellybridge; };
    };
}

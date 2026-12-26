#!/usr/bin/env bash
# A throwaway Jellyfin server with generated videos, for testing which audio
# and subtitle tracks play, are remembered and are reported. Reports move
# resume points, so they must never be tested against a real account.
#
#   server.sh start [tag]   start (default tag 10.11); prints the config directory
#   server.sh state         what the server shows as playing and remembers
#   server.sh remember <item name> <audio> <subtitle>
#                           set a title's tracks as another client would
#   server.sh stop          remove the container and its data
#
# Needs ffmpeg, mkvmerge and rootless podman. Listens on localhost only.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ROOT=${JB_TRACK_TEST:-${TMPDIR:-/tmp}/jellybridge-track-test}
PORT=${JB_TRACK_TEST_PORT:-18096}
NAME=jellybridge-track-test

# Subtitle text says which file it is, so a screenshot proves what plays.
subtitle() { # file, text
    awk -v text="$2" 'BEGIN {
        for (i = 0; i < 60; i++)
            printf "%d\n00:%02d:%02d,000 --> 00:%02d:%02d,000\n%s %d\n\n",
                i + 1, i * 2 / 60, i * 2 % 60, (i * 2 + 2) / 60, (i * 2 + 2) % 60, text, i + 1
    }' >"$1"
}

media() {
    [ -f "$ROOT/media/.complete" ] && return
    rm -rf -- "$ROOT/media" "$ROOT/parts"
    local movie="$ROOT/media/movies/Track Movie (2020)" show="$ROOT/media/shows/Track Show (2021)"
    mkdir -p "$ROOT/parts" "$movie" "$show/Season 01" "$show/Season 02"
    cd "$ROOT/parts"
    ffmpeg -v error -f lavfi -i testsrc2=size=1280x720:rate=24:duration=120 \
        -c:v libx264 -preset ultrafast -crf 30 -g 48 v.mkv
    local tone
    for tone in eng:330 fin:440 jpn:550 com:660; do
        ffmpeg -v error -f lavfi -i "sine=frequency=${tone#*:}:duration=120" -c:a aac -b:a 64k "${tone%:*}.mka"
    done
    subtitle full.srt "ENGLISH FULL"
    subtitle forced.srt "ENGLISH FORCED"
    subtitle sdh.srt "ENGLISH SDH"
    subtitle fin.srt "FINNISH"

    # Languages are tagged the way real files do it: en, en-US, ja, eng.
    local eng=(--default-track-flag 0:1 eng.mka)
    local forced=(--track-name 0:Forced --forced-display-flag 0:1 --default-track-flag 0:0 forced.srt)
    local sdh=(--track-name 0:SDH --default-track-flag 0:0 sdh.srt)
    mkvmerge -q -o "$movie/Track Movie (2020).mkv" v.mkv \
        --language 0:eng "${eng[@]}" \
        --language 0:fin --default-track-flag 0:0 fin.mka \
        --language 0:eng --track-name "0:Director Commentary" --default-track-flag 0:0 com.mka \
        --language 0:eng --default-track-flag 0:0 full.srt \
        --language 0:eng "${forced[@]}" --language 0:eng "${sdh[@]}"
    subtitle "$movie/Track Movie (2020).fin.srt" "FINNISH FILE"
    # Two files the server gives the same name.
    subtitle "$movie/Track Movie (2020).en.srt" "ENGLISH FILE A"
    subtitle "$movie/Track Movie (2020).eng.srt" "ENGLISH FILE B"

    mkvmerge -q -o "$show/Season 01/Track Show (2021) S01E01.mkv" v.mkv \
        --language 0:en-US "${eng[@]}" --language 0:ja --default-track-flag 0:0 jpn.mka \
        --language 0:en --default-track-flag 0:0 full.srt --language 0:en "${forced[@]}" \
        --language 0:fi --default-track-flag 0:0 fin.srt
    mkvmerge -q -o "$show/Season 01/Track Show (2021) S01E02.mkv" v.mkv \
        --language 0:en --track-name "0:Writers Commentary" --default-track-flag 0:0 com.mka \
        --language 0:ja --default-track-flag 0:0 jpn.mka --language 0:en "${eng[@]}" \
        --language 0:en "${forced[@]}" --language 0:en "${sdh[@]}" \
        --language 0:en --default-track-flag 0:0 full.srt --language 0:fi --default-track-flag 0:0 fin.srt
    mkvmerge -q -o "$show/Season 02/Track Show (2021) S02E01.mkv" v.mkv \
        --language 0:en "${eng[@]}" \
        --language 0:fi --default-track-flag 0:0 fin.srt --language 0:en --default-track-flag 0:0 full.srt
    cd "$HERE"
    rm -rf -- "$ROOT/parts"
    touch "$ROOT/media/.complete"
}

remove_container() { podman rm --force --time 1 --ignore "$NAME" >/dev/null 2>&1 || true; }

case "${1:-}" in
start)
    mkdir -p "$ROOT"
    media
    remove_container
    podman run --detach --name "$NAME" --userns=keep-id \
        --publish "127.0.0.1:$PORT:8096" --volume "$ROOT/media:/media:ro" \
        --tmpfs /cache --mount type=tmpfs,destination=/config,tmpfs-mode=1777 \
        "docker.io/jellyfin/jellyfin:${2:-10.11}" >/dev/null
    python3 "$HERE/server.py" "$PORT" "$ROOT" setup
    ;;
state) python3 "$HERE/server.py" "$PORT" "$ROOT" state ;;
remember) python3 "$HERE/server.py" "$PORT" "$ROOT" remember "${@:2}" ;;
stop)
    remove_container
    rm -rf -- "$ROOT"
    ;;
*)
    sed -n '2,13s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"
    exit 2
    ;;
esac

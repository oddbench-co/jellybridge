"""Talks to the throwaway server of server.sh: first set-up, and its state."""

import json
import os
import sys
import time
import urllib.error
import urllib.request

port, root, command, *arguments = sys.argv[1:]
base = f"http://127.0.0.1:{port}"
state_file = os.path.join(root, "state.json")
config = os.path.join(root, "config", "jellybridge")


def call(method, path, body=None, token=None):
    client = 'MediaBrowser Client="track-test", Device="script", DeviceId="track-test", Version="1"'
    if token:
        client += f', Token="{token}"'
    request = urllib.request.Request(
        base + path,
        method=method,
        headers={"Content-Type": "application/json", "Authorization": client},
        data=None if body is None else json.dumps(body).encode(),
    )
    answer = urllib.request.urlopen(request, timeout=30).read()
    return json.loads(answer) if answer else None


def wait_for(what, attempt, seconds=120):
    for _ in range(seconds):
        try:
            result = attempt()
            if result is not None:
                return result
        except (urllib.error.URLError, ConnectionError):
            pass
        time.sleep(1)
    sys.exit(f"gave up waiting for {what}")


def write_private(path, value):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(descriptor, "w") as file:
        json.dump(value, file)


def setup():
    wait_for("the server", lambda: call("GET", "/Startup/Configuration"))
    call("POST", "/Startup/Configuration",
         {"UICulture": "en-US", "MetadataCountryCode": "US", "PreferredMetadataLanguage": "en"})
    call("GET", "/Startup/User")
    call("POST", "/Startup/User", {"Name": "tester", "Password": "tester"})
    call("POST", "/Startup/RemoteAccess",
         {"EnableRemoteAccess": True, "EnableAutomaticPortMapping": False})
    call("POST", "/Startup/Complete")
    login = call("POST", "/Users/AuthenticateByName", {"Username": "tester", "Pw": "tester"})
    token, user = login["AccessToken"], login["User"]["Id"]

    def library(name, kind, path, types, refresh):
        # No metadata lookups: the titles are made up.
        options = {"PathInfos": [{"Path": path}], "EnableRealtimeMonitor": False,
                   "TypeOptions": [{"Type": item, "MetadataFetchers": [], "ImageFetchers": []}
                                   for item in types]}
        call("POST", f"/Library/VirtualFolders?name={name}&collectionType={kind}&refreshLibrary={refresh}",
             {"LibraryOptions": options}, token)

    library("Movies", "movies", "/media/movies", ["Movie"], "false")
    library("Shows", "tvshows", "/media/shows", ["Series", "Season", "Episode"], "true")

    def scanned():
        items = call("GET", f"/Users/{user}/Items?Recursive=true&IncludeItemTypes=Movie,Episode"
                            "&Fields=MediaStreams", token=token)["Items"]
        ready = len(items) == 4 and all(len(item.get("MediaStreams", [])) > 2 for item in items)
        return items if ready else None

    items = {}
    for item in wait_for("the library scan", scanned):
        name = "Movie" if item["Type"] == "Movie" else f"S{item['ParentIndexNumber']}E{item['IndexNumber']}"
        items[name] = item["Id"]
        if item["Type"] == "Episode":
            items["Show"], items[f"Season {item['ParentIndexNumber']}"] = item["SeriesId"], item["SeasonId"]
    items["Collection"] = call("POST", f"/Collections?name=Track%20Collection&ids={items['Movie']}",
                               token=token)["Id"]
    write_private(state_file, {"token": token, "user": user, "items": items})
    os.makedirs(config, mode=0o700, exist_ok=True)
    write_private(os.path.join(config, "session.json"), {"serverUrl": base, "token": token, "userId": user})
    settings = os.path.join(config, "settings.json")
    if os.path.lexists(settings):
        os.remove(settings)
    for name, item in sorted(items.items()):
        print(f"{name:12} {item}")
    print("version     ", call("GET", "/System/Info/Public")["Version"])
    print("config      ", os.path.dirname(config))


def saved():
    with open(state_file) as file:
        value = json.load(file)
    return value["token"], value["user"], value["items"]


def defaults(token, user, item):
    source = call("GET", f"/Users/{user}/Items/{item}", token=token)["MediaSources"][0]
    return source.get("DefaultAudioStreamIndex"), source.get("DefaultSubtitleStreamIndex")


def state():
    token, user, items = saved()
    names = {item: name for name, item in items.items()}
    for session in call("GET", "/Sessions", token=token):
        playing = session.get("NowPlayingItem")
        if playing:
            play = session["PlayState"]
            print("playing", names.get(playing["Id"], playing["Id"]), "audio", play.get("AudioStreamIndex"),
                  "subtitle", play.get("SubtitleStreamIndex"), "paused" if play.get("IsPaused") else "")
    for name in ("Movie", "S1E1", "S1E2", "S2E1"):
        audio, subtitle = defaults(token, user, items[name])
        print(f"{name:6} audio {audio} subtitle {subtitle}")


def remember(name, audio, subtitle):
    token, _, items = saved()
    target = {"ItemId": items[name], "MediaSourceId": items[name], "PositionTicks": 0}
    call("POST", "/Sessions/Playing", target, token)
    call("POST", "/Sessions/Playing/Progress",
         {**target, "AudioStreamIndex": int(audio), "SubtitleStreamIndex": int(subtitle)}, token)
    call("POST", "/Sessions/Playing/Stopped", target, token)
    state()


{"setup": setup, "state": state, "remember": remember}[command](*arguments)

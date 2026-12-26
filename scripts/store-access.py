"""Supply one publishing command with its current store credential on a hosted runner."""

import datetime as dt
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile

from cryptography.fernet import Fernet

# Public host key published by GitHub at https://api.github.com/meta.
GITHUB_HOST = "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"


def read_state(store):
    remote = os.environ.pop("STORE_REMOTE")
    deploy_key = os.environ.pop("STORE_READ_KEY")
    cipher = Fernet(os.environ.pop("STORE_STATE_KEY").encode())
    if not re.fullmatch(r"[a-zA-Z0-9-]+/[\w.-]+", remote):
        raise SystemExit("Invalid store configuration")

    with tempfile.TemporaryDirectory(dir="/dev/shm") as directory:
        root = Path(directory)
        identity, hosts = root / "identity", root / "hosts"
        identity.write_text(deploy_key.strip() + "\n")
        identity.chmod(0o600)
        hosts.write_text(GITHUB_HOST + "\n")
        ssh = shlex.join([
            "ssh", "-F", "/dev/null", "-i", str(identity), "-o", "IdentitiesOnly=yes",
            "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=15",
            "-o", f"UserKnownHostsFile={hosts}",
        ])

        def git(*args):
            return subprocess.run(
                ["git", *args], cwd=root, env={"PATH": os.environ["PATH"], "HOME": str(root),
                "GIT_SSH_COMMAND": ssh, "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0"},
                stdin=subprocess.DEVNULL, capture_output=True, timeout=60, check=True,
            ).stdout

        # No checkout, hooks, submodules or execution of the private repository's code.
        git("init", "--bare", "--quiet")
        git("fetch", "--quiet", "--no-tags", "--depth=1", f"git@github.com:{remote}.git", "refs/heads/state")
        state = json.loads(cipher.decrypt(git("show", f"FETCH_HEAD:{store}.enc")))
    expires = dt.date.fromisoformat(state["expires"])
    if state["store"] != store or expires <= dt.datetime.now(dt.timezone.utc).date():
        raise SystemExit("Incorrect or expired store credential")
    return state


def main():
    store = sys.argv[1]
    if store not in ("snap", "copr"):
        raise SystemExit("Unknown store")
    try:
        state = read_state(store)
        if store == "snap":
            credentials = {"SNAPCRAFT_STORE_CREDENTIALS": state["value"]}
        else:
            credentials = {"COPR_" + k.upper(): state[k] for k in ("username", "login", "token")}
        if not all(credentials.values()):
            raise ValueError
    except Exception:
        raise SystemExit("Could not load the current store credential") from None

    # Store tools can include request details in errors. Do not copy their output
    # or derived credentials into Actions logs, artifacts or subsequent steps.
    result = subprocess.run(sys.argv[2:], env={**os.environ, **credentials}, capture_output=True)
    if result.returncode:
        raise SystemExit(f"{store} verification or publication failed. Check the private renewal workflow and store.")
    print(f"{store} access verified. Store command completed successfully.")


if __name__ == "__main__":
    main()

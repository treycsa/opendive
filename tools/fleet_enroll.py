#!/usr/bin/env python3
"""Create and install a one-time, mutually authenticated OpenDive desktop fleet.

The inventory is deliberately private and contains only operator-selected names and SSH
targets. Tailscale IDs and addresses are read from each machine and checked against the
controller's live status before any files are created.
"""

from __future__ import annotations

import argparse
import datetime as dt
import ipaddress
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID


MAX_INVENTORY_BYTES = 64 * 1024
MAX_STATUS_BYTES = 1024 * 1024
MAX_MEMBERS_BYTES = 128 * 1024
MAX_PEERS = 12
TAILSCALE_V4 = ipaddress.ip_network("100.64.0.0/10")
NAME_RE = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,30}[A-Za-z0-9])?\Z")
SSH_ALIAS_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
SSH_USER_RE = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,31}\Z")
REMOTE_TAILSCALE = "/Applications/Tailscale.app/Contents/MacOS/Tailscale"


class EnrollError(Exception):
    """A safe-to-display enrollment error."""


@dataclass(frozen=True)
class Target:
    name: str
    ssh_target: str | None
    node_id: str
    address: ipaddress.IPv4Address


def _require_keys(value: Any, expected: set[str], label: str) -> dict[str, Any]:
    if not isinstance(value, dict) or set(value) != expected:
        raise EnrollError(f"The private inventory has an invalid {label} object.")
    return value


def _valid_name(value: Any) -> str:
    if not isinstance(value, str) or NAME_RE.fullmatch(value) is None or value.lower() == "all":
        raise EnrollError("Inventory node names must be 1–32 ASCII letters, digits, or hyphens and cannot be 'all'.")
    return value


def _valid_ssh_target(value: Any) -> str:
    if not isinstance(value, str) or not value or len(value) > 96:
        raise EnrollError("An inventory SSH target is invalid.")
    if SSH_ALIAS_RE.fullmatch(value):
        return value
    if value.count("@") == 1:
        username, address = value.split("@", 1)
        if SSH_USER_RE.fullmatch(username):
            try:
                parsed = ipaddress.ip_address(address)
            except ValueError:
                parsed = None
            if isinstance(parsed, ipaddress.IPv4Address) and parsed in TAILSCALE_V4:
                return value
    raise EnrollError("SSH targets must be a configured host alias or user@Tailscale-IPv4 address.")


def load_inventory(path: Path) -> tuple[str, list[tuple[str, str]]]:
    try:
        if path.is_symlink() or not path.is_file():
            raise EnrollError("The private inventory must be a regular local file.")
        raw = path.read_bytes()
    except OSError as exc:
        raise EnrollError("The private inventory could not be read.") from exc
    if len(raw) > MAX_INVENTORY_BYTES:
        raise EnrollError("The private inventory is too large.")
    try:
        value = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise EnrollError("The private inventory is not valid JSON.") from exc
    root = _require_keys(value, {"schema_version", "local", "peers"}, "root")
    if root["schema_version"] != 1:
        raise EnrollError("The private inventory schema version is unsupported.")
    local = _require_keys(root["local"], {"name"}, "local")
    local_name = _valid_name(local["name"])
    peers = root["peers"]
    if not isinstance(peers, list) or not 1 <= len(peers) <= MAX_PEERS:
        raise EnrollError(f"The inventory must list between 1 and {MAX_PEERS} peers.")
    parsed: list[tuple[str, str]] = []
    names = {local_name.casefold()}
    targets: set[str] = set()
    for item in peers:
        peer = _require_keys(item, {"name", "ssh_target"}, "peer")
        name = _valid_name(peer["name"])
        target = _valid_ssh_target(peer["ssh_target"])
        if name.casefold() in names or target.casefold() in targets:
            raise EnrollError("Inventory node names and SSH targets must be unique.")
        names.add(name.casefold())
        targets.add(target.casefold())
        parsed.append((name, target))
    return local_name, parsed


def _run_bounded(
    argv: list[str], *, input_bytes: bytes | None = None, timeout: float = 15.0, limit: int = MAX_STATUS_BYTES
) -> bytes:
    try:
        process = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE if input_bytes is not None else subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            shell=False,
        )
    except OSError as exc:
        raise EnrollError("A required local command could not be started.") from exc
    try:
        output, _ = process.communicate(input=input_bytes, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        process.kill()
        process.communicate()
        raise EnrollError("A Tailscale or SSH command timed out.") from exc
    if process.returncode != 0:
        raise EnrollError("A Tailscale or SSH command failed; check the local connection and verified SSH host keys.")
    if len(output) > limit:
        raise EnrollError("A command returned an oversized response.")
    return output


def _local_tailscale_command() -> list[str]:
    if sys.platform == "win32":
        program_files = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
        installed = program_files / "Tailscale" / "tailscale.exe"
        if installed.is_file():
            return [str(installed), "status", "--json"]
    if sys.platform == "darwin":
        installed = Path(REMOTE_TAILSCALE)
        if installed.is_file():
            return [str(installed), "status", "--json"]
    executable = shutil.which("tailscale")
    if executable:
        return [executable, "status", "--json"]
    raise EnrollError("The local Tailscale CLI was not found.")


def _ssh_base(target: str) -> list[str]:
    executable = shutil.which("ssh")
    if not executable:
        raise EnrollError("OpenSSH client was not found on this machine.")
    return [
        executable,
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oCheckHostIP=yes",
        "-oUpdateHostKeys=no",
        "-oConnectTimeout=6",
        "-oControlMaster=no",
        "-oControlPath=none",
        target,
    ]


def _remote_status(ssh_target: str) -> bytes:
    command = shlex.quote(REMOTE_TAILSCALE) + " status --json"
    return _run_bounded(_ssh_base(ssh_target) + [command], timeout=12.0)


def _status_object(raw: bytes) -> dict[str, Any]:
    if len(raw) > MAX_STATUS_BYTES:
        raise EnrollError("Tailscale returned an oversized status response.")
    try:
        value = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise EnrollError("Tailscale returned an unreadable status response.") from exc
    if not isinstance(value, dict):
        raise EnrollError("Tailscale returned an unreadable status response.")
    return value


def _checked_node_identity(entry: Any) -> tuple[str, ipaddress.IPv4Address]:
    if not isinstance(entry, dict):
        raise EnrollError("Tailscale did not provide a node identity.")
    node_id = entry.get("ID")
    if (
        not isinstance(node_id, str)
        or not node_id
        or len(node_id) > 256
        or any(ord(character) < 32 or ord(character) == 127 for character in node_id)
    ):
        raise EnrollError("Tailscale returned an invalid node ID.")
    raw_addresses = entry.get("TailscaleIPs")
    if not isinstance(raw_addresses, list):
        raise EnrollError("Tailscale did not provide a node IPv4 address.")
    addresses: set[ipaddress.IPv4Address] = set()
    for raw_address in raw_addresses:
        if not isinstance(raw_address, str):
            continue
        try:
            address = ipaddress.ip_address(raw_address)
        except ValueError:
            continue
        if isinstance(address, ipaddress.IPv4Address) and address in TAILSCALE_V4:
            addresses.add(address)
    if len(addresses) != 1:
        raise EnrollError("Tailscale must report exactly one distinct Tailscale IPv4 address per node.")
    return node_id, next(iter(addresses))


def discover_nodes(local_name: str, peer_inventory: list[tuple[str, str]]) -> list[Target]:
    local_status = _status_object(_run_bounded(_local_tailscale_command()))
    local_entry = local_status.get("Self")
    local_id, local_address = _checked_node_identity(local_entry)
    targets = [Target(local_name, None, local_id, local_address)]

    for name, ssh_target in peer_inventory:
        remote_status = _status_object(_remote_status(ssh_target))
        remote_entry = remote_status.get("Self")
        remote_id, remote_address = _checked_node_identity(remote_entry)
        if not isinstance(remote_entry, dict) or str(remote_entry.get("OS", "")).lower() != "macos":
            raise EnrollError(f"Inventory peer '{name}' is not a macOS Tailscale node.")
        if remote_entry.get("Online") is False:
            raise EnrollError(f"Tailscale reports peer '{name}' offline.")
        targets.append(Target(name, ssh_target, remote_id, remote_address))

    seen_ids: set[str] = set()
    seen_addresses: set[ipaddress.IPv4Address] = set()
    for target in targets:
        if target.node_id in seen_ids or target.address in seen_addresses:
            raise EnrollError("Tailscale reported a duplicate node ID or address.")
        seen_ids.add(target.node_id)
        seen_addresses.add(target.address)

    peers = local_status.get("Peer")
    if not isinstance(peers, dict):
        raise EnrollError("The controller Tailscale status has no peer list.")
    controller_by_id: dict[str, dict[str, Any]] = {}
    for value in peers.values():
        if isinstance(value, dict) and isinstance(value.get("ID"), str):
            node_id = value["ID"]
            if node_id in controller_by_id:
                raise EnrollError("The controller Tailscale status has an ambiguous peer ID.")
            controller_by_id[node_id] = value
    for target in targets[1:]:
        controller_peer = controller_by_id.get(target.node_id)
        if controller_peer is None or controller_peer.get("Online") is not True:
            raise EnrollError(f"The controller cannot confirm online Tailscale peer '{target.name}'.")
        _, controller_address = _checked_node_identity(controller_peer)
        if controller_address != target.address:
            raise EnrollError(f"The controller's address for '{target.name}' does not match its own status.")
    return targets


def _local_fleet_path() -> Path:
    if sys.platform == "win32":
        root = os.environ.get("LOCALAPPDATA")
        if not root:
            raise EnrollError("LOCALAPPDATA is not available for the current Windows user.")
        return Path(root) / "com.opendive.app" / "fleet"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "com.opendive.app" / "fleet"
    raise EnrollError("Fleet enrollment is supported on Windows and macOS hosts.")


def _assert_new_directory(path: Path) -> None:
    if path.is_symlink() or path.exists():
        raise EnrollError("A fleet configuration already exists; refusing to overwrite it.")
    parent = path.parent
    if parent.is_symlink():
        raise EnrollError("The application data directory is missing or unsafe.")
    if parent.exists():
        if not parent.is_dir():
            raise EnrollError("The application data directory is missing or unsafe.")
    elif parent.parent.is_symlink() or not parent.parent.is_dir():
        raise EnrollError("The application data directory is missing or unsafe.")


def _remote_install_program() -> str:
    # This program is constant. All enrollment values arrive as bounded JSON on stdin.
    return r'''import json, os, pathlib, stat, sys
MAX=512*1024
FILES={"ca.der","members.json","identity.pk8","start-muted",".opendive-enrollment-marker"}
def fail():
    print('{"ok":false}')
    raise SystemExit(2)
def write_file(folder,name,data):
    fd=os.open(str(folder/name),os.O_WRONLY|os.O_CREAT|os.O_EXCL|getattr(os,"O_NOFOLLOW",0),0o600)
    try:
        with os.fdopen(fd,"wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
    except BaseException:
        try: os.close(fd)
        except OSError: pass
        raise
def safe_remove(folder,token):
    try:
        if not folder.exists() and not folder.is_symlink(): return True
        if folder.is_symlink() or not folder.is_dir(): return False
        marker=folder/".opendive-enrollment-marker"
        names=set(os.listdir(folder))
        if not names and not marker.exists():
            folder.rmdir()
            return True
        if marker.is_symlink() or not marker.is_file() or marker.read_text("ascii")!=token: return False
        if not names.issubset(FILES): return False
        for name in names:
            entry=folder/name
            if entry.is_symlink() or not entry.is_file(): return False
        for name in names: (folder/name).unlink()
        folder.rmdir()
        return True
    except OSError:
        return False
def main():
    raw=sys.stdin.buffer.read(MAX+1)
    if len(raw)>MAX: fail()
    try: obj=json.loads(raw)
    except Exception: fail()
    if not isinstance(obj,dict) or obj.get("op") not in ("preflight","deploy","rollback"): fail()
    base=pathlib.Path.home()/"Library"/"Application Support"/"com.opendive.app"
    folder=base/"fleet"
    op=obj["op"]
    if op=="preflight":
        if base.is_symlink() or (base.exists() and not base.is_dir()) or folder.is_symlink() or folder.exists(): fail()
        if base.exists() and not os.access(str(base),os.W_OK|os.X_OK): fail()
        print('{"ok":true}')
        return
    if op=="rollback":
        token=obj.get("token")
        print('{"ok":true}' if isinstance(token,str) and safe_remove(folder,token) else '{"ok":false}')
        return
    try:
        token=obj["token"]
        files=obj["files"]
        if not isinstance(token,str) or len(token)!=43 or not isinstance(files,dict) or set(files)!={"ca.der","members.json","identity.pk8","start-muted"}: fail()
        decoded={}
        import base64
        for name,value in files.items():
            if not isinstance(value,str) or len(value)>MAX*2: fail()
            decoded[name]=base64.b64decode(value,validate=True)
        if len(decoded["members.json"])>128*1024 or not decoded["identity.pk8"] or not decoded["ca.der"]: fail()
        made_base=not base.exists()
        if made_base: base.mkdir(mode=0o700,parents=True,exist_ok=True)
        if base.is_symlink() or not base.is_dir(): fail()
        if made_base: os.chmod(str(base),0o700)
        folder.mkdir(mode=0o700)
        os.chmod(str(folder),0o700)
        write_file(folder,".opendive-enrollment-marker",token.encode("ascii"))
        for name,data in decoded.items(): write_file(folder,name,data)
        print('{"ok":true}')
    except BaseException:
        if isinstance(locals().get("token"),str): safe_remove(folder,token)
        fail()
main()
'''


def _remote_program_command(program: str) -> str:
    # The source is fixed and base64-safe; no inventory value enters the remote shell string.
    import base64

    wrapped = "import base64;exec(base64.b64decode(" + repr(base64.b64encode(program.encode("utf-8")).decode("ascii")) + "))"
    return "python3 -c " + shlex.quote(wrapped)


def _remote_call(ssh_target: str, payload: dict[str, Any], *, timeout: float = 20.0) -> bool:
    encoded = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    result = _run_bounded(
        _ssh_base(ssh_target) + [_remote_program_command(_remote_install_program())],
        input_bytes=encoded,
        timeout=timeout,
        limit=MAX_STATUS_BYTES,
    )
    try:
        response = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return False
    return isinstance(response, dict) and response.get("ok") is True


def preflight_remote(ssh_target: str) -> None:
    if not _remote_call(ssh_target, {"op": "preflight"}):
        raise EnrollError("A Mac preflight failed; it may lack Python 3 or already have fleet configuration.")


def make_certificates(targets: list[Target]) -> tuple[bytes, dict[str, tuple[bytes, bytes]]]:
    now = dt.datetime.now(dt.timezone.utc).replace(tzinfo=None)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "OpenDive ephemeral fleet CA")])
    ca_cert = (
        x509.CertificateBuilder()
        .subject_name(ca_name)
        .issuer_name(ca_name)
        .public_key(ca_key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - dt.timedelta(minutes=5))
        .not_valid_after(now + dt.timedelta(days=365))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .add_extension(
            x509.KeyUsage(
                digital_signature=True,
                content_commitment=False,
                key_encipherment=False,
                data_encipherment=False,
                key_agreement=False,
                key_cert_sign=True,
                crl_sign=True,
                encipher_only=None,
                decipher_only=None,
            ),
            critical=True,
        )
        .sign(ca_key, hashes.SHA256())
    )
    ca_der = ca_cert.public_bytes(serialization.Encoding.DER)
    certificates: dict[str, tuple[bytes, bytes]] = {}
    for target in targets:
        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, target.name)])
        certificate = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(ca_cert.subject)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - dt.timedelta(minutes=5))
            .not_valid_after(now + dt.timedelta(days=365))
            .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
            .add_extension(
                x509.SubjectAlternativeName([x509.IPAddress(target.address)]),
                critical=False,
            )
            .add_extension(
                x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH, ExtendedKeyUsageOID.CLIENT_AUTH]),
                critical=False,
            )
            .add_extension(
                x509.KeyUsage(
                    digital_signature=True,
                    content_commitment=False,
                    key_encipherment=False,
                    data_encipherment=False,
                    key_agreement=True,
                    key_cert_sign=False,
                    crl_sign=False,
                    encipher_only=None,
                    decipher_only=None,
                ),
                critical=True,
            )
            .sign(ca_key, hashes.SHA256())
        )
        private_der = key.private_bytes(
            serialization.Encoding.DER,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        certificates[target.name] = (certificate.public_bytes(serialization.Encoding.DER), private_der)
    return ca_der, certificates


def _members_json(local: Target, all_targets: list[Target], certificates: dict[str, tuple[bytes, bytes]]) -> bytes:
    def wire(target: Target) -> dict[str, Any]:
        certificate = certificates[target.name][0]
        return {
            "name": target.name,
            "id": target.node_id,
            "address": str(target.address),
            "certificate": list(certificate),
        }

    members = {"local": wire(local), "peers": [wire(target) for target in all_targets if target.name != local.name]}
    encoded = json.dumps(members, separators=(",", ":")).encode("utf-8")
    if len(encoded) > MAX_MEMBERS_BYTES:
        raise EnrollError("Generated fleet membership data exceeds the OpenDive size limit.")
    return encoded


def _secure_local_directory(path: Path) -> None:
    if sys.platform == "win32":
        principal = os.environ.get("USERDOMAIN", "") + "\\" + os.environ.get("USERNAME", "")
        if principal == "\\" or any(character in principal for character in '"\r\n'):
            raise EnrollError("The current Windows account could not be resolved for private file permissions.")
        result = subprocess.run(
            ["icacls", str(path), "/inheritance:r", "/grant:r", f"{principal}:(OI)(CI)F"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
            shell=False,
        )
        if result.returncode != 0:
            raise EnrollError("Could not apply user-private permissions to the local fleet directory.")
    else:
        os.chmod(path, 0o700)


def _write_local_file(folder: Path, name: str, data: bytes) -> None:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(str(folder / name), flags, 0o600)
    try:
        with os.fdopen(descriptor, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
    except BaseException:
        try:
            os.close(descriptor)
        except OSError:
            pass
        raise


def _cleanup_local(folder: Path, token: str) -> bool:
    try:
        if not folder.exists() and not folder.is_symlink():
            return True
        if folder.is_symlink() or not folder.is_dir():
            return False
        marker = folder / ".opendive-enrollment-marker"
        names = set(os.listdir(folder))
        if not names and not marker.exists():
            folder.rmdir()
            return True
        if marker.is_symlink() or not marker.is_file() or marker.read_text("ascii") != token:
            return False
        allowed = {"ca.der", "members.json", "identity.pk8", ".opendive-enrollment-marker"}
        if not names.issubset(allowed):
            return False
        for name in names:
            entry = folder / name
            if entry.is_symlink() or not entry.is_file():
                return False
        for name in names:
            (folder / name).unlink()
        folder.rmdir()
        return True
    except OSError:
        return False


def install_local(path: Path, ca_der: bytes, members: bytes, private_key: bytes, token: str) -> None:
    _assert_new_directory(path)
    created = False
    created_parent = False
    try:
        if not path.parent.exists():
            path.parent.mkdir(mode=0o700)
            created_parent = True
        path.mkdir(mode=0o700)
        created = True
        _secure_local_directory(path)
        _write_local_file(path, ".opendive-enrollment-marker", token.encode("ascii"))
        _write_local_file(path, "ca.der", ca_der)
        _write_local_file(path, "members.json", members)
        _write_local_file(path, "identity.pk8", private_key)
    except BaseException as exc:
        cleaned = True
        if created:
            cleaned = _cleanup_local(path, token)
        if created_parent:
            try:
                path.parent.rmdir()
            except OSError:
                cleaned = False
        if not cleaned:
            raise EnrollError("Local installation failed; cleanup could not be confirmed.") from exc
        if isinstance(exc, EnrollError):
            raise
        raise EnrollError("Local installation failed; its new files were removed.") from exc


def _files_payload(ca_der: bytes, members: bytes, private_key: bytes, token: str) -> dict[str, Any]:
    import base64

    return {
        "op": "deploy",
        "token": token,
        "files": {
            "ca.der": base64.b64encode(ca_der).decode("ascii"),
            "members.json": base64.b64encode(members).decode("ascii"),
            "identity.pk8": base64.b64encode(private_key).decode("ascii"),
            "start-muted": "",
        },
    }


def deploy(local_name: str, peer_inventory: list[tuple[str, str]]) -> None:
    local_path = _local_fleet_path()
    _assert_new_directory(local_path)
    targets = discover_nodes(local_name, peer_inventory)
    for _, ssh_target in peer_inventory:
        preflight_remote(ssh_target)

    ca_der, certificates = make_certificates(targets)
    local_target = targets[0]
    local_token = secrets.token_urlsafe(32)
    remote_installed: list[tuple[str, str, str]] = []
    local_installed = False
    try:
        # Install the controller first; every remote command remains a fixed script with JSON stdin.
        install_local(
            local_path,
            ca_der,
            _members_json(local_target, targets, certificates),
            certificates[local_target.name][1],
            local_token,
        )
        local_installed = True
        for target in targets[1:]:
            assert target.ssh_target is not None
            token = secrets.token_urlsafe(32)
            payload = _files_payload(
                ca_der,
                _members_json(target, targets, certificates),
                certificates[target.name][1],
                token,
            )
            try:
                installed = _remote_call(target.ssh_target, payload, timeout=30.0)
            except BaseException:
                try:
                    removed = _remote_call(target.ssh_target, {"op": "rollback", "token": token}, timeout=15.0)
                except BaseException:
                    removed = False
                if not removed:
                    raise EnrollError(f"Fleet installation failed on '{target.name}'; rollback could not be confirmed.")
                raise
            if not installed:
                try:
                    removed = _remote_call(target.ssh_target, {"op": "rollback", "token": token}, timeout=15.0)
                except BaseException:
                    removed = False
                if not removed:
                    raise EnrollError(f"Fleet installation failed on '{target.name}'; rollback could not be confirmed.")
                raise EnrollError(f"Fleet installation failed on '{target.name}'.")
            remote_installed.append((target.name, target.ssh_target, token))
    except BaseException as exc:
        rollback_failures: list[str] = []
        for name, ssh_target, token in reversed(remote_installed):
            try:
                removed = _remote_call(ssh_target, {"op": "rollback", "token": token}, timeout=15.0)
            except BaseException:
                removed = False
            if not removed:
                rollback_failures.append(name)
        if local_installed and not _cleanup_local(local_path, local_token):
            rollback_failures.append(local_name)
        if isinstance(exc, EnrollError):
            if rollback_failures:
                raise EnrollError(f"{exc} Rollback needs attention on: {', '.join(rollback_failures)}.") from exc
            raise
        if rollback_failures:
            raise EnrollError(
                "Fleet installation failed; rollback needs attention on: " + ", ".join(rollback_failures) + "."
            ) from exc
        raise EnrollError("Fleet installation failed; the newly created configuration files were removed.") from exc

    print(f"Installed a mutually authenticated OpenDive fleet for {len(targets)} nodes.")
    for target in targets:
        print(f"  {target.name}: ready")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Preflight or install OpenDive desktop fleet TLS identities.")
    parser.add_argument("action", choices=("preflight", "deploy"))
    parser.add_argument("--inventory", required=True, type=Path, help="private JSON file with local name and peer SSH targets")
    args = parser.parse_args(argv)
    try:
        local_name, peers = load_inventory(args.inventory)
        if args.action == "preflight":
            _assert_new_directory(_local_fleet_path())
            nodes = discover_nodes(local_name, peers)
            for _, ssh_target in peers:
                preflight_remote(ssh_target)
            print(f"Preflight passed for {len(nodes)} OpenDive nodes; no files were created.")
            for target in nodes:
                print(f"  {target.name}: reachable and Tailscale identity confirmed")
            return 0
        deploy(local_name, peers)
        return 0
    except EnrollError as exc:
        print(f"fleet enrollment: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())

"""Linux Electron updater. Only the trusted main process selects a release."""
import ctypes
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
MARKER = '.atelier-release.json'
PACKAGE = 'apps/atelier-electron/package.json'
DEFAULT_REPO = 'alexandrie-dev/alexandrie-atelier'
LINKS = {'hoh-desktop': 'scripts/run-electron.sh', 'hoh': 'bin/hoh',
         'atelier-electron': 'hoh-desktop', 'runtime/resources/app': '../../apps/atelier-electron'}
RESERVE = 64 * 1024**2
MAX_EXPANDED = 1024**3


def emit(**data):
    print(json.dumps(data), flush=True)


def repository(name):
    if not re.fullmatch(r'[A-Za-z0-9._-]+/[A-Za-z0-9._-]+', name) or set(name.split('/')) & {'.', '..'}:
        raise ValueError('Expected a GitHub owner/repository pair.')
    return name


def checksum(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024**2), b''):
            digest.update(chunk)
    return digest.hexdigest()


def inventory(root):
    files = {}
    for path in root.rglob('*'):
        name = path.relative_to(root).as_posix()
        mode = path.lstat().st_mode
        if stat.S_ISLNK(mode):
            if os.readlink(path) != LINKS.get(name):
                raise ValueError('Unexpected symbolic link in Atelier.')
            files[name] = os.readlink(path)
        elif stat.S_ISDIR(mode):
            files[name] = '/'
        elif stat.S_ISREG(mode):
            if name != MARKER:
                files[name] = checksum(path)
        else:
            raise ValueError('Unexpected file in Atelier.')
    return files


def stamp(root):
    data = {'version': json.loads((root / PACKAGE).read_text())['version'],
            'repo': repository(os.getenv('HOH_RELEASE_REPOSITORY', DEFAULT_REPO)),
            'files': inventory(root)}
    (root / MARKER).write_text(json.dumps(data, sort_keys=True) + '\n')


def version_key(version):
    if not re.fullmatch(r'(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}(?:\+[a-zA-Z0-9.-]+)?', version, re.ASCII):
        raise ValueError('Invalid stable release version.')
    return tuple(map(int, version.split('+')[0].split('.')))


def select(release, installed, arch):
    if release is None:
        return {'kind': 'noRelease'}, None
    tag = release['tag_name']
    version = tag[1:] if tag.startswith('v') else tag
    if release['draft'] or release['prerelease'] or '-' in version.split('+')[0] or version_key(version) <= version_key(installed):
        return {'kind': 'upToDate'}, None
    name = f'Atelier-Electron-linux-{arch}.tar.zst'
    asset = next((a for a in release['assets'] if a['name'] == name and a['state'] == 'uploaded'), None)
    if not asset:
        return {'kind': 'noCompatiblePackage', 'version': version}, None
    digest = asset.get('digest') or ''
    if not (re.fullmatch(r'sha256:[a-f0-9]{64}', digest) and 0 < asset['size'] <= 512 * 1024**2
            and isinstance(asset['id'], int) and asset['id'] > 0):
        raise ValueError('Invalid GitHub package size, identifier or SHA-256.')
    return {'kind': 'available', 'version': version}, {
        'tag': tag, 'version': version, 'name': name, 'size': asset['size'],
        'id': asset['id'], 'sha256': digest[7:]}


class SecureRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not newurl.startswith('https://'):
            raise ValueError('Only HTTPS release downloads are supported.')
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def request(url, token, archive=False, offset=0):
    req = urllib.request.Request(url, headers={
        'User-Agent': 'Atelier-Updater', 'Accept': 'application/octet-stream' if archive else 'application/vnd.github+json'})
    if token:
        req.add_unredirected_header('Authorization', 'Bearer ' + token)
    if offset:
        req.add_header('Range', f'bytes={offset}-')
    return urllib.request.build_opener(SecureRedirect).open(req, timeout=45 if archive else 20)


def metadata(url, token):
    with request(url, token) as response:
        limit = 2 * 1024**2
        data = response.read(limit + 1)
        if len(data) > limit:
            raise ValueError('GitHub release metadata is too large.')
        return json.loads(data)


def lookup(api, selected):
    url = api + '/releases/' + ('tags/' + selected['tag'] if selected else 'latest')
    token = None
    try:
        return metadata(url, None), None
    except urllib.error.HTTPError as error:
        if error.code == 404 and not selected:
            try:
                metadata(api, None)
                return None, None
            except urllib.error.HTTPError:
                pass
        if error.code not in (401, 403, 404):
            raise
        try:
            token = subprocess.check_output(['gh', 'auth', 'token', '--hostname', 'github.com'],
                                            text=True, timeout=10, stdin=subprocess.DEVNULL,
                                            stderr=subprocess.DEVNULL).strip()
        except (OSError, subprocess.SubprocessError):
            pass
        if not token:
            raise
    try:
        return metadata(url, token), token
    except urllib.error.HTTPError as error:
        if error.code != 404 or selected:
            raise
        metadata(api, token)
        return None, token


def space(directory, required):
    if shutil.disk_usage(directory).free < required + RESERVE:
        raise ValueError('Not enough disk space to update Atelier.')


def download(api, token, offer, cache):
    archive = cache / 'archive.part'
    digest = cache / 'archive.sha256'
    size = offer['size']
    if not digest.exists() or digest.read_text() != offer['sha256']:
        archive.unlink(missing_ok=True)
        digest.write_text(offer['sha256'])
    offset = archive.stat().st_size if archive.exists() else 0
    if offset > size:
        archive.unlink()
        offset = 0

    def progress():
        emit(progress=dict(kind='downloading', version=offer['version'], receivedBytes=offset, totalBytes=size))

    space(cache, size - offset)
    progress()
    if offset < size:
        with request(f"{api}/releases/assets/{offer['id']}", token, True, offset) as response:
            if response.status == 200:
                offset = 0
            elif response.status != 206 or not response.headers.get('Content-Range', '').startswith(f'bytes {offset}-'):
                raise ValueError('Invalid GitHub download range.')
            with archive.open('ab' if offset else 'wb') as out:
                while chunk := response.read(512 * 1024):
                    offset += len(chunk)
                    if offset > size:
                        raise ValueError('GitHub download exceeds the release size.')
                    out.write(chunk)
                    progress()
    if offset != size:
        raise ValueError('Incomplete update download. Retry to resume.')
    if checksum(archive) != offer['sha256']:
        archive.unlink()
        raise ValueError('The downloaded update failed SHA-256 verification.')
    return archive


def unpack(archive, target, bundle):
    # Extract regular files only. Recreate the four known links after all writes.
    links = set()
    expanded = 0
    with subprocess.Popen(['zstd', '-dc', '--', archive], stdout=subprocess.PIPE) as zstd:
        try:
            with tarfile.open(fileobj=zstd.stdout, mode='r|') as tar:
                for entry in tar:
                    path = Path(entry.name)
                    if '..' in path.parts or path.parts[:1] != (bundle,):
                        raise ValueError('Invalid Atelier archive path.')
                    name = path.relative_to(bundle).as_posix()
                    out = target / name
                    if entry.isdir():
                        out.mkdir(parents=True, exist_ok=True)
                    elif entry.issym() and LINKS.get(name) == entry.linkname:
                        links.add(name)
                    elif entry.isfile() and entry.size >= 0:
                        expanded += entry.size
                        if expanded > MAX_EXPANDED:
                            raise ValueError('Expanded package is too large.')
                        space(target, entry.size)
                        out.parent.mkdir(parents=True, exist_ok=True)
                        with out.open('xb') as dest:
                            shutil.copyfileobj(tar.extractfile(entry), dest)
                        out.chmod(0o700 if entry.mode & 0o111 else 0o600)
                    else:
                        raise ValueError('Unexpected entry in Atelier archive.')
            while zstd.stdout.read(65536):
                pass
        finally:
            zstd.stdout.close()
        if zstd.wait() or links != LINKS.keys():
            raise ValueError('Incomplete Atelier archive.')
    for name in links:
        (target / name).symlink_to(LINKS[name])


def validate(root, version, repo, arch):
    data = json.loads((root / MARKER).read_text())
    if data != {'version': version, 'repo': repo, 'files': inventory(root)}:
        raise ValueError('Atelier package contents do not match the manifest.')
    if json.loads((root / PACKAGE).read_text())['version'] != version:
        raise ValueError('Unexpected Electron version.')
    for name in ['scripts/run-electron.sh', 'scripts/update-electron.py', 'ui/dist/index.html',
                 'apps/atelier-electron/main.cjs', 'apps/atelier-electron/update.cjs']:
        if not (root / name).stat().st_size:
            raise ValueError('Incomplete Atelier application.')
    if not os.access(root / 'hoh-desktop', os.X_OK):
        raise ValueError('Missing Atelier launcher.')
    for name in ['bin/hoh', 'bin/atelier-server', 'runtime/atelier-electron']:
        with (root / name).open('rb') as executable:
            header = executable.read(20)
        if (header[:6] != b'\x7fELF\x02\x01' or not os.access(root / name, os.X_OK)
                or int.from_bytes(header[18:20], 'little') != {'x86_64': 62, 'aarch64': 183}[arch]):
            raise ValueError('Invalid Atelier executable for this system.')


def sync_dir(path):
    fd = os.open(path, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def exchange(left, right, *, durable=True):
    libc = ctypes.CDLL(None, use_errno=True)
    # RENAME_EXCHANGE keeps the launcher at its original path even during a crash.
    if libc.renameat2(-100, os.fsencode(left), -100, os.fsencode(right), 2):
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
    if durable:
        sync_dir(left.parent)
        sync_dir(right.parent)


def identity(path):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError('Expected an Atelier installation directory.')
    return [info.st_dev, info.st_ino]


def recover(root, state):
    journal = state / 'pending'
    old, new = json.loads(journal.read_text())
    pair = [identity(root), identity(state / 'bundle')]
    if pair == [new, old]:
        exchange(root, state / 'bundle')
    elif pair != [old, new]:
        raise ValueError('The previous Atelier installation could not be identified.')
    journal.unlink()
    sync_dir(state)


def launch(root, args, **extra):
    return subprocess.Popen([root / 'hoh-desktop', *args], env={**os.environ, **extra},
                            cwd=Path.home(), start_new_session=True,
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def trial_launch(root, state, args):
    nonce = secrets.token_hex(32)
    ready = state / 'ready'
    ready.unlink(missing_ok=True)
    child = launch(root, args, ATELIER_UPDATE_TRIAL=nonce)
    deadline = time.monotonic() + 45
    try:
        while child.poll() is None and time.monotonic() < deadline:
            if ready.exists() and ready.read_text() == nonce:
                (state / 'pending').unlink()
                sync_dir(state)
                return True
            time.sleep(.075)
    finally:
        if (state / 'pending').exists() and child.poll() is None:
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
    return False


def handoff(root, state, args):
    candidate = state / 'bundle'
    journal = state / 'pending'
    with (state / 'journal.tmp').open('w') as stream:
        json.dump([identity(root), identity(candidate)], stream)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(state / 'journal.tmp', journal)
    sync_dir(state)
    try:
        exchange(root, candidate)
        trial_launch(root, state, args)
    finally:
        if journal.exists():
            recover(root, state)
            launch(root, args, ATELIER_UPDATE_ROLLBACK='1')


def install(api, token, offer, state, current, arch):
    if (state / 'pending').exists():
        raise ValueError('Restart Atelier to recover the previous update.')
    if not shutil.which('zstd'):
        raise ValueError('The update requires zstd, but it was not found on PATH.')
    archive = download(api, token, offer, state)
    emit(progress=dict(kind='installing', version=offer['version']))
    bundle = state / 'bundle'
    with tempfile.TemporaryDirectory(dir=state) as work:
        candidate = Path(work)
        unpack(archive, candidate, offer['name'].removesuffix('.tar.zst'))
        validate(candidate, offer['version'], current['repo'], arch)
        validate(ROOT, current['version'], current['repo'], arch)
        # Probe atomic exchange on the installation filesystem before closing.
        with tempfile.TemporaryDirectory(dir=state) as first, tempfile.TemporaryDirectory(dir=state) as second:
            exchange(Path(first), Path(second), durable=False)
        if bundle.exists():
            # Never recursively delete an unknown or subsequently modified tree.
            if inventory(bundle) != json.loads((bundle / MARKER).read_text())['files']:
                bundle.rename(state / ('retired-' + secrets.token_hex(8)))
            else:
                shutil.rmtree(bundle)
        candidate.rename(bundle)
    archive.unlink()
    parent = os.getppid()
    emit(result=dict(kind='restarting', version=offer['version']))
    command = sys.stdin.readline()
    if not command:
        return
    args = json.loads(command)['restart']
    deadline = time.monotonic() + 10
    while os.getppid() == parent and time.monotonic() < deadline:
        time.sleep(.05)
    if os.getppid() == parent:
        return
    with (ROOT / MARKER).open() as lease:
        while True:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    launch(ROOT, args, ATELIER_UPDATE_ROLLBACK='1')
                    return
                time.sleep(.05)
        handoff(ROOT, state, args)
    if inventory(bundle) == json.loads((bundle / MARKER).read_text())['files']:
        shutil.rmtree(bundle)


def managed(current):
    if not os.access(ROOT.parent, os.W_OK) or not os.access(ROOT, os.W_OK):
        return False
    try:
        return inventory(ROOT) == current['files']
    except (ValueError, OSError):
        return False


def main(action):
    os.umask(0o077)
    if action == 'stamp':
        stamp(Path(sys.argv[2]))
        return
    state = ROOT.parent / ('.' + ROOT.name + '.update')
    if action != 'recover':
        selected = json.loads(sys.stdin.readline()) if action == 'install' else None
        current = json.loads((ROOT / MARKER).read_text())
        api = 'https://api.github.com/repos/' + repository(current['repo'])
        arch = platform.machine()
        release, token = lookup(api, selected)
        result, offer = select(release, current['version'], arch)
        if action == 'check':
            if offer and not managed(current):
                result['kind'], offer = 'manualUpdateAvailable', None
            emit(result=result, offer=offer)
            return
        if action != 'install' or not offer or selected != offer:
            raise ValueError('The selected release changed. Check for updates again.')
    state.mkdir(mode=0o700, exist_ok=True)
    info = state.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('The update folder is not private.')
    fd = os.open(state, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if action == 'recover':
            with (ROOT / MARKER).open() as lease:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                recover(ROOT, state)
        else:
            install(api, token, offer, state, current, arch)
    finally:
        os.close(fd)


if __name__ == '__main__':
    try:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        main(sys.argv[1])
    except urllib.error.HTTPError as error:
        if error.code == 429 or (error.code == 403 and error.headers.get('X-RateLimit-Remaining') == '0'):
            emit(error={'githubRateLimitStatus': error.code})
        else:
            emit(error=f'GitHub returned HTTP {error.code}. Check repository access and gh auth login.')
        sys.exit(1)
    except Exception as error:
        emit(error=str(error))
        sys.exit(1)

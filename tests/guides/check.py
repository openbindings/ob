#!/usr/bin/env python3
"""Run the commands of the guides in docs and compare what they print: check.py OB [--plant]

Every `$` command of a console block runs in order, at a terminal, in a new folder that stands for
/home/sam. The practice programs of docs/examples answer them, on this computer alone. Port 4010 of
the guides is always taken: a program that is not the practice service listens there, and must
receive nothing. So the reader's way to another port is tried each time. Times, digests and
identifiers are compared as patterns. Whatever does not run is listed with the reason. Needs macOS
or Linux, with bash and jq.
--plant puts one wrong command in and succeeds only if exactly that one is found.
"""
import difflib, json, os, pty, re, select, shutil, signal, socket, subprocess, sys, tempfile, threading, time, urllib.request
from pathlib import Path

DOCS = Path(__file__).resolve().parents[2] / 'docs'
QUESTION = b'? [y/N] '


def edit(name, old, new):
    def change(folder):
        text = (folder / name).read_text(encoding='utf-8')
        if text.count(old) != 1:
            sys.exit(f'{name} has no single {old!r}')
        (folder / name).write_text(text.replace(old, new), encoding='utf-8')
    return change


def block(text, start):
    """The json block that begins with this text, which the guide tells the reader to copy."""
    [found] = [b for b in re.findall(r'^```json\n(.*?)^```', text, re.M | re.S) if b.startswith(start)]
    return found


# What each guide tells the reader to do by hand, done just before the command that needs it.
def getting_started(text):
    return {
        'ob validate notes.obi.json': edit('notes.obi.json', '  "operations": {}\n', block(text, '  "operations"')),
        'ob context set tasks.obi.json api @context.json':
            lambda folder: (folder / 'context.json').write_text(block(text, '{\n  "security"')),
        'ob source add tasks.obi.json api --from tasks.openapi.json --replace --check':
            edit('tasks.openapi.json', '"/tasks/{id}": {\n', '"/tasks/{id}": {\n' + block(text, '      "delete"')),
    }


def migrating(text):
    [base] = set(re.findall(r'http://127\.0\.0\.1:\d+', text))
    context = {'security': ['bearerAuth'], 'credentials': {base: {'bearerAuth': 'example-token'}}}
    task = urllib.request.Request(base + '/tasks', b'{"title":"Water the beds"}', {'Content-Type': 'application/json'})
    return {
        # Stands for the call of ob 0.1 just above it, so that the next task gets the number the guide shows.
        "ob invoke tasks.obi.json createTask --input '{\"payload\":{\"title\":\"Water the beds\"}}'":
            lambda folder: urllib.request.urlopen(task).read(),
        'ob context set tasks.obi.json api @context.json':
            lambda folder: (folder / 'context.json').write_text(json.dumps(context)),
    }


# The practice folder, the files that the guide copies into it, and what is done by hand.
GUIDES = {
    'getting-started.md': ('ob-practice', ('tasks.openapi.json', 'tasks_service.py'), getting_started),
    'migrating-from-0.1.md': ('ob-migrating', ('tasks.openapi.json', 'tasks_service.py'), migrating),
    'command-line-programs.md': ('ob-notes', ('notes', 'notes.usage.kdl', 'notes.obi.json'), lambda text: {}),
    'operation-graphs.md': ('ob-graphs', ('outline.obi.json', 'folder.obi.json'), lambda text: {}),
}


def at_a_terminal(program, home, folder, command, answer):
    """What a person sees, both outputs together, and the exit status. Types answer at a question."""
    env = {'PATH': f"{program.parent}:{folder}:{os.environ['PATH']}", 'HOME': str(home),
           'OB_CONFIG_DIR': str(folder / 'config'), 'TERM': 'dumb', 'LANG': 'C.UTF-8'}
    child, terminal = pty.fork()
    if child == 0:
        os.chdir(folder)
        os.execve('/bin/bash', ['bash', '-c', 'stty cols 1000; ' + command], env)
    seen, limit = b'', time.monotonic() + 30
    while True:
        if not select.select([terminal], [], [], max(0, limit - time.monotonic()))[0]:
            os.kill(child, signal.SIGKILL)
            seen += b'\nTIME LIMIT'
            break
        try:
            data = os.read(terminal, 65536)
        except OSError:  # Linux ends a terminal this way
            data = b''
        if not data:
            break
        seen += data
        if seen.endswith(QUESTION):
            os.write(terminal, answer.encode() + b'\n')
    status = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
    os.close(terminal)
    return seen.decode().replace('\r\n', '\n').replace(str(home), '/home/sam').rstrip('\n'), status


def alike(text):
    for pattern, name in ((r'\b20\d\d-\d\d-\d\dT[\d:]+Z', '<time>'), (r'sha256:[0-9a-f]{64}', '<digest>'),
                          (r'\b[0-9a-f]{32}\b', '<id>')):
        text = re.sub(pattern, name, text)
    return text


class Stranger:
    """Somebody else's program at port 4010. It keeps what it is sent, and answers nothing."""

    def __init__(self):
        self.received = []
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            self.listener.bind(('127.0.0.1', 4010))
        except OSError:
            print('Another program has port 4010 already, so this run cannot see what it receives.')
            return
        self.listener.listen()
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        while True:
            caller = self.listener.accept()[0]
            caller.settimeout(5)
            with caller:
                try:
                    data = caller.recv(65536)
                except OSError:
                    data = b''
            if data:  # The practice service only looks whether the port answers, and sends nothing.
                self.received.append(data)


def start(folder):
    """Start the service as the guide says. The first line that it prints, and the process."""
    child = subprocess.Popen(['python3', 'tasks_service.py'], cwd=folder, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True)
    ready = select.select([child.stdout], [], [], 30)[0]
    return child.stdout.readline().strip() if ready else 'nothing in 30 seconds', child


def service(folder, text):
    """The practice service at a port of its own, reached as the guide tells a reader whose 4010 is
    taken, and the guide with that number wherever it shows 4010."""
    said, child = start(folder)
    if 'Press Ctrl+C' in said or child.wait(30) != 1 or 'Port 4010 is in use by another program.' not in said:
        child.kill()
        sys.exit(f'the practice service does not refuse a port that is taken: {said}')
    with socket.socket() as free:
        free.bind(('127.0.0.1', 0))
        port = str(free.getsockname()[1])
    edit('tasks.openapi.json', '4010', port)(folder)
    said, child = start(folder)
    threading.Thread(target=child.stdout.read, daemon=True).start()
    if f"```text\n{said.replace(port, '4010')}\n```" not in (DOCS / 'getting-started.md').read_text(encoding='utf-8'):
        child.kill()
        sys.exit(f'getting-started.md does not show the line to wait for: {said}')
    return child, text.replace('4010', port)


def commands(text):
    """Line, command and shown output of each command in the console blocks."""
    for found in re.finditer(r'^```console\n(.*?)^```', text, re.M | re.S):
        line = text[:found.start()].count('\n') + 2
        for part in re.split(r'^(?=\$ )', found[1], flags=re.M):
            lines = part.splitlines()
            if part.startswith('$ '):
                end = 1
                while end < len(lines) and lines[end].startswith('> '):
                    end += 1
                yield line, '\n'.join(l[2:] for l in lines[:end]), '\n'.join(lines[end:])
            line += len(lines)


def check(program, home, plant):
    ran, left_out, wrong, stranger = 0, [], [], Stranger()
    for guide, (name, files, by_hand) in GUIDES.items():
        text = (DOCS / guide).read_text(encoding='utf-8')
        if plant and guide == 'getting-started.md':
            text = text.replace('\n$ ob kind\n', '\n$ ob kinds\n', 1)
        for shell in re.finditer(r'^```sh\n(.*?)^```', text, re.M | re.S):
            place = f"{guide}:{text[:shell.start()].count(chr(10)) + 2}"
            left_out.append((place, shell[1].splitlines()[0] + ' ...', 'a sh block shows no output to compare'))
        folder = home / name
        folder.mkdir()
        for file in files:
            (folder / file).write_bytes((DOCS / 'examples' / file).read_bytes())
            (folder / file).chmod((DOCS / 'examples' / file).stat().st_mode)
        running = None
        if 'tasks_service.py' in files:
            running, text = service(folder, text)
        edits = by_hand(text)
        last = 0
        try:
            # A second visit must work from the same files.
            visits = 2 if guide == 'operation-graphs.md' else 1
            for line, command, shown in list(commands(text)) * visits:
                place = f'{guide}:{line}'
                reason = 'needs ob 0.1' if re.search(r'ob-0\.1|interface\.json|before\.sha256', command) else \
                    'asks about a command that was left out' if command == 'echo $?' and last is None else None
                if reason:
                    left_out.append((place, command, reason))
                    last = None
                    continue
                if command in edits:
                    edits.pop(command)(folder)
                typed = re.search(re.escape(QUESTION.decode()) + r'(\w+)', shown)
                before = f'(exit {last}); ' if command == 'echo $?' else ''
                printed, last = at_a_terminal(program, home, folder, before + command, typed[1] if typed else 'n')
                ran += 1
                if alike(printed) != alike(shown):
                    wrong.append(command)
                    print(f'\n{place}: $ {command}')
                    print(*list(difflib.unified_diff(alike(shown).splitlines(), alike(printed).splitlines(), n=0,
                                                     lineterm='', fromfile='the guide', tofile='ob')), sep='\n')
        finally:
            if running:
                running.terminate()
                running.wait()
        for command in edits:
            wrong.append(command)
            print(f'\n{guide} no longer has the command {command!r}, before which this check changes a file')
    for guide in GUIDES:  # A command in a block of another language would be lost without a word.
        text = (DOCS / guide).read_text(encoding='utf-8')
        if 'ob runtime ' in text or 'interface:runtime' in text:
            wrong.append(guide)
            print(f'\n{guide} uses the retired registration preview')
        changes = re.search(r'^\$ ob (?:shortcut (?:add|remove)|context (?:set|remove)) ', text, re.M)
        private = ('export OB_CONFIG_DIR="$PWD/config"', 'export OB_CONFIG_DIR="$HOME/ob-0.2-trial"')
        if changes and not any(command in text[:changes.start()].splitlines() for command in private):
            wrong.append(guide)
            print(f'\n{guide} changes the settings of the reader')
        text = re.sub(r'^```console\n.*?^```', '', text, flags=re.M | re.S)
        for command in re.findall(r'^\$ (.*)', text, re.M):
            wrong.append(command)
            print(f'\n{guide} shows this command outside a console block: {command}')
    for data in stranger.received:
        wrong.append('port 4010')
        print(f'\nThe other program at port 4010 received {data[:200]!r}')
    return ran, left_out, wrong


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))  # So that a stopped run ends the service too.
    program, plant = Path(sys.argv[1]).resolve(strict=True), sys.argv[2:] == ['--plant']
    with_commands = {page.name for page in DOCS.glob('*.md') if '\n```console\n' in page.read_text(encoding='utf-8')}
    if with_commands != set(GUIDES):
        sys.exit(f'this check does not know what to do with {sorted(with_commands ^ set(GUIDES))}')
    with tempfile.TemporaryDirectory() as home:
        ran, left_out, wrong = check(program, Path(home).resolve(), plant)
    print('\nNot run:')
    for place, command, reason in left_out:
        print(f'  {place}: {command.splitlines()[0]}\n    {reason}')
    print(f'\n{ran} commands ran, {len(left_out)} places left out, {len(wrong)} differ')
    if plant:
        print('the planted command was found' if wrong == ['ob kinds'] else 'expected exactly the planted command to differ')
        return wrong != ['ob kinds']
    return bool(wrong)


if __name__ == '__main__':
    sys.exit(main())

#!/usr/bin/env python3
"""ci_job.py JOB [key=value]   Runs the `run:` steps of one job of .github/workflows/ci.yml in this checkout, each as CI does, and prints a line for each.
For a commit that has no pull request. It goes on after a failed step, and exits 1 if one failed. Disposable Linux machine with Docker only."""
import os, re, subprocess, sys, tempfile, time
import yaml
root = os.getcwd(); job_name = sys.argv[1]; matrix = dict(a.split('=', 1) for a in sys.argv[2:])
flow = yaml.safe_load(open('.github/workflows/ci.yml')); job = flow['jobs'][job_name]; temp = tempfile.mkdtemp(); outputs = {}; bad = []; ran = 0
head = subprocess.run(['git', 'rev-parse', 'HEAD', 'HEAD^{tree}'], capture_output=True, text=True).stdout.split()
print(f'commit {head[0]} tree {head[1]} job {job_name} {matrix}', flush=True)
def fill(text):
    def one(m):
        e = m[1].strip()
        if e == 'github.workspace': return root
        if e == 'runner.temp': return temp
        if e.startswith('matrix.'): return str(matrix[e[7:]])
        if e.startswith('steps.'): p = e.split('.'); return outputs.get(p[1], {}).get(p[3], '')
        if e.startswith('env.'): return str((flow.get('env') or {}).get(e[4:], ''))
        raise SystemExit(f'unknown expression {e}')
    return re.sub(r'\$\{\{(.*?)\}\}', one, str(text))
def wanted(cond):
    if cond is None: return True
    tests = re.findall(r"matrix\.(\w+) (==|!=) '?(\w+)'?", cond)
    if tests:
        got = [(str(matrix.get(k)) == v) == (op == '==') for k, op, v in tests]; return any(got) if '||' in cond else all(got)
    return 'success' in cond
env = {**os.environ, 'CI': 'true', 'GITHUB_WORKSPACE': root, 'RUNNER_TEMP': temp, 'GITHUB_SHA': head[0], 'GITHUB_STEP_SUMMARY': f'{temp}/summary'}
# t3-route hides these from the command, and the scripts of the repository ask for them before they touch a database.
if os.path.isdir('/opt/hostedtoolcache') and os.path.isdir('/home/runner'): env.update(GITHUB_ACTIONS='true', RUNNER_ENVIRONMENT='github-hosted', GITHUB_JOB=job_name)
def run(name, text, extra, where, shell, ident):
    global ran
    files = {k: f'{temp}/{k}' for k in ('GITHUB_ENV', 'GITHUB_PATH', 'GITHUB_OUTPUT')}
    for f in files.values(): open(f, 'w').close()
    began = time.time(); log = f'{temp}/step.log'; ran += 1
    with open(log, 'w') as out: code = subprocess.run(['bash', '-e', *(['-o', 'pipefail'] if shell else []), '-c', text], cwd=os.path.join(root, where), env={**env, **files, **extra}, stdout=out, stderr=subprocess.STDOUT).returncode
    lines = open(log, errors='replace').read().splitlines()
    print(f"{'ok  ' if code == 0 else 'FAIL'} {name} | exit {code} | {time.time() - began:.0f} s", flush=True)
    tests = [re.search(r'(\d+) passed; (\d+) failed; (\d+) ignored', l) for l in lines if l.startswith('test result:')]
    if tests: print('        all Rust tests: %d passed, %d failed, %d ignored' % tuple(sum(int(t[i]) for t in tests) for i in (1, 2, 3)))
    for l in [l for l in lines if re.search(r'^test result:|^running \d+ tests|^\s+(Tests|Test Files)\s|^\s+\d+ (passed|failed|flaky|skipped)|/login', l)][-60:]: print('       ', l.strip()[:200])
    if code: bad.append(name); print('\n'.join(l for l in lines if re.search(r'FAILED|panicked|error(\[|:)|✘|^\s+\d+\) ', l))[:6000]); print('\n'.join(lines[-60:]), flush=True)
    def pairs(path): return dict(l.split('=', 1) for l in open(path).read().splitlines() if '=' in l)
    env.update(pairs(files['GITHUB_ENV'])); outputs[ident] = pairs(files['GITHUB_OUTPUT'])
    for p in open(files['GITHUB_PATH']).read().split(): env['PATH'] = f"{p}:{env['PATH']}"
base = (job.get('defaults') or {}).get('run', {}); env.update({k: fill(v) for k, v in {**(flow.get('env') or {}), **(job.get('env') or {})}.items()})
for s in job['steps']:
    if not wanted(s.get('if')): continue
    uses = s.get('uses', '')
    if uses == './.github/actions/postgres':
        a = yaml.safe_load(open('.github/actions/postgres/action.yml')); given = {k: v['default'] for k, v in a['inputs'].items()} | (s.get('with') or {})
        run('PostgreSQL', a['runs']['steps'][0]['run'], {k.upper(): fill(v) for k, v in given.items()}, '.', True, s.get('id', 'postgres'))
    elif uses.startswith('pnpm/action-setup') and 'failure' not in str(s.get('if')): run('pnpm', f"npm i -g pnpm@{flow['env']['PNPM_VERSION']}", {}, '.', True, 'pnpm')
    elif 'run' in s:
        if job_name == 'web-e2e' and 'chromium.launch' in s['run']: run('browser', 'pnpm exec playwright install --with-deps chromium', {}, base.get('working-directory', '.'), True, 'browser')
        run(s.get('name') or s['run'].strip().splitlines()[0][:150], fill(s['run']), {k: fill(v) for k, v in (s.get('env') or {}).items()}, fill(s.get('working-directory') or base.get('working-directory', '.')), s.get('shell') or base.get('shell'), s.get('id', '_'))
print(f'{ran} steps, {len(bad)} failed: {bad}'); sys.exit(1 if bad or not ran else 0)

"""Run git baseline or pass the release binary for model and render timings."""
import os, tempfile, time, subprocess, sys, statistics, pathlib
binary = os.path.abspath(sys.argv[1]) if len(sys.argv)>1 else None
def git(*args):
    return subprocess.check_output(['git',*args])
def measure(name, args, runs=5):
    times=[]
    for _ in range(runs):
        start=time.perf_counter()
        data=git(*args)
        times.append(round((time.perf_counter()-start)*1000,2))
    print(name, "records", data.count(bytes(1)), "ms", times, "median",statistics.median(times),flush=True)
    return data
os.environ.update(GIT_CONFIG_GLOBAL=os.devnull,GIT_CONFIG_NOSYSTEM="1")
for k in list(os.environ):
    if k in ('GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR','GIT_OBJECT_DIRECTORY'): del os.environ[k]
print(git('--version').decode())
for shape in ['nested','flat','mixed']:
    print(shape,flush=True)
    with tempfile.TemporaryDirectory() as d:
        prev=os.getcwd()
        os.chdir(d)
        try:
            git('init','-q')
            for i in range(1000 if shape=='mixed' else 1):
                p=pathlib.Path('src',str(i))
                p.mkdir(parents=True)
                (p/'base.c').write_text('int base;\n')
            git('add','src')
            git('-c','user.email=test@example.com','-c','user.name=test','commit','-qm','base')
            for i in range(100000):
                p=pathlib.Path('SDK' if shape=='flat' else ('src' if shape=='mixed' else 'SDK')+'/'+str(i//100))
                if i%100==0: p.mkdir(parents=True,exist_ok=True)
                (p/f'f{i}.h').write_text(f'#define K{i} {i}\n')
            status=['status','--porcelain=v2','-z','-uno','--no-renames']
            measure('tracked',status)
            paths=measure('grouped',['ls-files','-zo','--exclude-standard','--directory','--no-empty-directory'])
            assert measure('all',['status','--porcelain=v2','-z','-uall']).count(bytes(1))==100000
            if binary: subprocess.run([binary,'--bench'],check=True)
            root='src' if shape=='mixed' else 'SDK'
            measure('stage',['add','--',root],1)
            assert measure('staged',status).count(bytes(1))==100000
            if binary: subprocess.run([binary,'--bench'],check=True)
            measure('unstage',['restore','--staged','--',root],1)
            assert not git(*status)
        finally: os.chdir(prev)

"""Run Git against the named release repository, even from inside a hook."""
import os
import subprocess


def git(root, *args, input=None, identity=None):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')}
    env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull,
               GIT_NO_REPLACE_OBJECTS='1',
               GIT_AUTHOR_NAME='Wefton', GIT_AUTHOR_EMAIL='wefton@users.noreply.github.com',
               GIT_COMMITTER_NAME='Wefton', GIT_COMMITTER_EMAIL='wefton@users.noreply.github.com')
    env.update(identity or {})
    command = ['git', '-C', root, '-c', 'core.hooksPath=' + os.devnull,
               '-c', 'core.fsmonitor=false', '-c', 'commit.gpgsign=false', *args]
    return subprocess.run(command, input=input, env=env, check=True, capture_output=True).stdout

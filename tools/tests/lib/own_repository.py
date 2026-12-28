"""For tests that make a git repository of their own.

A caller's GIT_DIR or GIT_INDEX_FILE beats `git -C` and the current folder, so without
this such a test commits into the caller's repository.
"""
import os
from unittest import mock

# `git rev-parse --local-env-vars`, and the namespace.
NAMES = (
    "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_CONFIG", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS",
    "GIT_DIR", "GIT_GRAFT_FILE", "GIT_IMPLICIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_NAMESPACE", "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY", "GIT_PREFIX", "GIT_REPLACE_REF_BASE", "GIT_SHALLOW_FILE", "GIT_WORK_TREE",
)


def own_repository(test):
    """Until `test` ends, git and the scripts it starts follow only their folder."""
    environment = mock.patch.dict(os.environ)
    environment.start()
    test.addCleanup(environment.stop)
    for name in NAMES:
        os.environ.pop(name, None)

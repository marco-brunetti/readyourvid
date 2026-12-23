"""In-process yt-dlp bridge for the Android app.

The Rust runner calls ``run`` with a JSON array of yt-dlp arguments and a working
directory. Calls are serialized with a process-wide lock, the working directory is
restored in ``finally``, and stdout/stderr are captured and returned as JSON so the
existing Rust parsing, retries, and cache paths stay unchanged.
"""

import contextlib
import io
import json
import os
import threading
import traceback

_LOCK = threading.Lock()


def configure(home, cache):
    """Point yt-dlp, the cache, and temp files at the app's private directories."""
    try:
        import certifi
    except Exception as error:
        raise RuntimeError(
            "could not import certifi for TLS verification: %s" % error
        ) from error
    bundle = certifi.where()
    if not isinstance(bundle, str) or not bundle:
        raise RuntimeError("certifi returned an empty CA bundle path")
    try:
        is_valid_bundle = os.path.isfile(bundle) and os.path.getsize(bundle) > 0
    except OSError as error:
        raise RuntimeError(
            "could not read the certifi CA bundle at %s: %s" % (bundle, error)
        ) from error
    if not is_valid_bundle:
        raise RuntimeError("the certifi CA bundle is missing or empty: %s" % bundle)
    for path in (home, cache):
        if path:
            os.makedirs(path, exist_ok=True)
    if home:
        os.environ["HOME"] = home
    if cache:
        os.environ["XDG_CACHE_HOME"] = cache
        os.environ["TMPDIR"] = cache
    os.environ["SSL_CERT_FILE"] = bundle
    os.environ["REQUESTS_CA_BUNDLE"] = bundle


def run(args_json, cwd):
    """Run yt-dlp in-process and return ``{"code", "stdout", "stderr"}`` as JSON."""
    try:
        args = json.loads(args_json)
        if not isinstance(args, list) or not all(isinstance(arg, str) for arg in args):
            raise ValueError("args must be a JSON array of strings")
    except Exception as error:
        return _result(1, "", "invalid yt-dlp arguments: %s" % error)

    stdout = io.StringIO()
    stderr = io.StringIO()
    code = 1
    previous_cwd = None
    changed_cwd = False
    with _LOCK:
        try:
            if cwd:
                previous_cwd = os.getcwd()
                os.chdir(cwd)
                changed_cwd = True
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                import yt_dlp

                try:
                    result = yt_dlp.main(args)
                    code = _normalize_code(result)
                except SystemExit as exit_error:
                    code = _normalize_exit(exit_error.code, stderr)
                except BaseException:
                    stderr.write(traceback.format_exc())
                    code = 1
        except Exception:
            stderr.write(traceback.format_exc())
            code = 1
        finally:
            if changed_cwd and previous_cwd is not None:
                try:
                    os.chdir(previous_cwd)
                except OSError as error:
                    stderr.write(
                        "could not restore the working directory to %s: %s\n"
                        % (previous_cwd, error)
                    )
                    if code == 0:
                        code = 1
    return _result(code, stdout.getvalue(), stderr.getvalue())


def _normalize_code(value):
    if value is None:
        return 0
    if isinstance(value, bool):
        return 1 if value else 0
    if isinstance(value, int):
        return value
    return 1


def _normalize_exit(code, stderr):
    if code is None:
        return 0
    if isinstance(code, bool):
        return 1 if code else 0
    if isinstance(code, int):
        return code
    stderr.write("%s\n" % (code,))
    return 1


def _result(code, stdout, stderr):
    if isinstance(code, bool):
        code = 1 if code else 0
    if not isinstance(code, int):
        code = 1
    return json.dumps({"code": code, "stdout": stdout, "stderr": stderr})

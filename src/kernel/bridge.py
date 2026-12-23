"""Rust-IDE <-> Jupyter kernel bridge.

The IDE starts this script with the project's interpreter and talks to it
in JSON lines: commands on stdin, events on stdout. The script starts an
ipykernel with jupyter_client and translates its messages, so the IDE needs
no ZeroMQ of its own. All ZeroMQ sockets are used from one thread.

Commands:
  {"cmd": "execute", "id": 1, "code": "...", "silent": false}
  {"cmd": "input", "value": "..."}      answer to an input() prompt
  {"cmd": "variables"}                  the user's variables
  {"cmd": "table", "request": 3, "name": "df", "offset": 0, "limit": 200,
   "sort": 1, "desc": false}             a page of a DataFrame or an array
  {"cmd": "complete", "request": 4, "code": "df.he", "pos": 5}
                                        completions at a cursor (in characters)
  {"cmd": "interrupt"} | {"cmd": "restart"} | {"cmd": "shutdown"}

Events: {"ev": "ready" | "busy" | "idle" | "input_echo" | "stream" |
"display" | "exception" | "done" | "stdin" | "variables" | "died" |
"fatal", ...}; see emit() calls below.
"""

import ast
import json
import os
import queue
import subprocess
import sys
import threading
import time

OUT = sys.stdout
STARTED = time.monotonic()


def emit(event, **fields):
    fields["ev"] = event
    OUT.write(json.dumps(fields, ensure_ascii=False) + "\n")
    OUT.flush()


try:
    from jupyter_client.kernelspec import KernelSpec
    from jupyter_client.manager import KernelManager
    import ipykernel  # noqa: F401  (the kernel itself must be importable)
except ImportError as err:
    emit(
        "fatal",
        reason="missing",
        message="В окружении нет ipykernel: %s" % err,
        install="ipykernel",
    )
    sys.exit(2)


if sys.platform == "win32":
    # The IDE starts this script without a console window. jupyter_client
    # would then start the kernel (a console program) in a window of its
    # own; CREATE_NO_WINDOW keeps it hidden. Interrupts do not need one.
    import jupyter_client.launcher as _launcher

    class _HiddenPopen(_launcher.Popen):
        def __init__(self, *args, **kwargs):
            kwargs["creationflags"] = kwargs.get("creationflags", 0) | 0x08000000
            super().__init__(*args, **kwargs)

    _launcher.Popen = _HiddenPopen


# Lives in the kernel. Starts with "_" so it stays out of the variable list.
HELPER = r'''
def __rust_ide_vars():
    import json as _json, types as _types
    _ip = get_ipython()
    _hidden = _ip.user_ns_hidden
    _skip = (_types.ModuleType, _types.FunctionType, _types.BuiltinFunctionType,
             _types.MethodType, type)
    _out = []
    for _name, _value in list(_ip.user_ns.items()):
        if _name.startswith("_") or _name in _hidden or isinstance(_value, _skip):
            continue
        if _name in ("In", "Out", "exit", "quit", "get_ipython"):
            continue
        _kind = type(_value).__name__
        _module = type(_value).__module__ or ""
        _size = ""
        _shape = getattr(_value, "shape", None)
        try:
            if isinstance(_shape, tuple):
                _size = " x ".join(str(_n) for _n in _shape) or "()"
                _dtype = getattr(_value, "dtype", None)
                if _dtype is not None and _module.startswith("numpy"):
                    _kind = "ndarray %s" % _dtype
            elif hasattr(_value, "__len__") and not isinstance(_value, (str, bytes)):
                _size = str(len(_value))
            elif isinstance(_value, (str, bytes)):
                _size = str(len(_value))
        except Exception:
            pass
        try:
            _text = repr(_value)
        except Exception as _err:
            _text = "<repr failed: %s>" % _err
        _text = " ".join(_text.split())
        if len(_text) > 300:
            _text = _text[:297] + "..."
        _table = (_module.startswith("pandas") and _kind in ("DataFrame", "Series")) or (
            _module.startswith("numpy") and getattr(_value, "ndim", 3) in (1, 2))
        _out.append({"name": _name, "type": _kind, "size": _size,
                     "value": _text, "table": _table})
    _out.sort(key=lambda _item: _item["name"].lower())
    return _json.dumps(_out, ensure_ascii=False)


def __rust_ide_table(_name, _offset, _limit, _sort, _desc):
    """A page of a DataFrame, Series or 1-2 dimensional array, sorted by
    column `_sort` (-1: by the index) when it is not None."""
    import json as _json
    _ip = get_ipython()
    if _name not in _ip.user_ns:
        return _json.dumps({"error": "Переменной %s больше нет." % _name}, ensure_ascii=False)
    _value = _ip.user_ns[_name]
    _max_cols = 200

    def _cell(_x):
        try:
            _text = str(_x)
        except Exception as _err:
            _text = "<%s>" % _err
        return _text if len(_text) <= 300 else _text[:297] + "..."

    _module = type(_value).__module__ or ""
    if _module.startswith("pandas"):
        import pandas as _pd
        if isinstance(_value, _pd.Series):
            _value = _value.to_frame(name=_value.name if _value.name is not None else _name)
        if not isinstance(_value, _pd.DataFrame):
            return _json.dumps({"error": "%s — не таблица." % _name}, ensure_ascii=False)
        _frame = _value
        if _sort is not None:
            if _sort < 0:
                _frame = _frame.sort_index(ascending=not _desc, kind="mergesort")
            elif _sort < _frame.shape[1]:
                _frame = _frame.sort_values(_frame.columns[_sort], ascending=not _desc,
                                            kind="mergesort", na_position="last")
        _page = _frame.iloc[_offset:_offset + _limit, :_max_cols]
        return _json.dumps({
            "columns": [_cell(_c) for _c in _page.columns],
            "dtypes": [str(_t) for _t in _page.dtypes],
            "index": [_cell(_i) for _i in _page.index],
            "rows": [[_cell(_x) for _x in _row]
                     for _row in _page.itertuples(index=False, name=None)],
            "total_rows": int(_frame.shape[0]),
            "total_cols": int(_frame.shape[1]),
        }, ensure_ascii=False)
    if _module.startswith("numpy") and getattr(_value, "ndim", 0) in (1, 2):
        import numpy as _np
        _array = _value if _value.ndim == 2 else _value.reshape(-1, 1)
        _order = _np.arange(_array.shape[0])
        if _sort is not None and 0 <= _sort < _array.shape[1]:
            _order = _np.argsort(_array[:, _sort], kind="stable")
            if _desc:
                _order = _order[::-1]
        elif _sort is not None and _sort < 0 and _desc:
            _order = _order[::-1]
        _rows = _order[_offset:_offset + _limit]
        _cols = min(_array.shape[1], _max_cols)
        return _json.dumps({
            "columns": [str(_c) for _c in range(_cols)],
            "dtypes": [str(_array.dtype)] * _cols,
            "index": [str(_r) for _r in _rows],
            "rows": [[_cell(_x) for _x in _array[_r, :_cols]] for _r in _rows],
            "total_rows": int(_array.shape[0]),
            "total_cols": int(_array.shape[1]),
        }, ensure_ascii=False)
    return _json.dumps({"error": "%s — не таблица." % _name}, ensure_ascii=False)
'''


class Bridge:
    def __init__(self):
        self.commands = queue.Queue()
        self.ids = {}  # msg_id -> IDE id (None for internal requests)
        self.helper_ready = False
        self.km = None
        self.kc = None

    # ---- kernel lifetime -------------------------------------------------

    def start(self):
        self.km = KernelManager(kernel_name="python3")
        # The kernel runs with this interpreter, not whatever "python3"
        # kernel spec the machine has installed (Anaconda, another venv).
        self.km._kernel_spec = KernelSpec(
            argv=[sys.executable, "-m", "ipykernel_launcher", "-f", "{connection_file}"],
            display_name="Python",
            language="python",
        )
        # The kernel's own stdout and stderr (C libraries, warnings) must not
        # reach the IDE's pipe: what the user prints comes over iopub.
        self.km.start_kernel(cwd=os.getcwd(), stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL)
        self.kc = self.km.client()
        self.kc.allow_stdin = True
        self.kc.start_channels()
        self.kc.wait_for_ready(timeout=60)
        self.helper_ready = False
        self.ids.clear()
        self.prepare()
        info = sys.version.split()[0]
        emit("ready", python=info, executable=sys.executable,
             seconds=round(time.monotonic() - STARTED, 2))

    def prepare(self):
        """The helpers, and plots at twice the pixels ("retina"), so they
        stay sharp when the IDE shows them big. Silent: a kernel without
        matplotlib just skips the setting."""
        self.send_execute(HELPER, None, silent=True)
        self.send_execute("%config InlineBackend.figure_format = 'retina'", None, silent=True)

    def stop(self):
        if self.kc is not None:
            self.kc.stop_channels()
        if self.km is not None and self.km.has_kernel:
            self.km.shutdown_kernel(now=True)

    # ---- commands --------------------------------------------------------

    def send_execute(self, code, ide_id, silent=False, expressions=None):
        msg_id = self.kc.execute(
            code,
            silent=silent,
            store_history=not silent,
            user_expressions=expressions or {},
            allow_stdin=not silent,
        )
        self.ids[msg_id] = ide_id
        return msg_id

    def handle_command(self, command):
        cmd = command.get("cmd")
        if cmd == "execute":
            self.send_execute(command.get("code", ""), command.get("id"),
                              silent=bool(command.get("silent")))
        elif cmd == "input":
            self.kc.input(command.get("value", ""))
        elif cmd == "variables":
            msg_id = self.send_execute(
                "", None, silent=True,
                expressions={"vars": "__rust_ide_vars()"})
            self.ids[msg_id] = "variables"
        elif cmd == "table":
            call = "__rust_ide_table(%r, %d, %d, %r, %r)" % (
                command.get("name", ""),
                int(command.get("offset", 0)),
                int(command.get("limit", 200)),
                command.get("sort"),
                bool(command.get("desc")),
            )
            msg_id = self.send_execute("", None, silent=True, expressions={"table": call})
            self.ids[msg_id] = ("table", command.get("request", 0), command.get("name", ""))
        elif cmd == "complete":
            msg_id = self.kc.complete(command.get("code", ""), int(command.get("pos", 0)))
            self.ids[msg_id] = ("complete", command.get("request", 0))
        elif cmd == "interrupt":
            self.km.interrupt_kernel()
        elif cmd == "restart":
            self.km.restart_kernel(now=True)
            self.kc.wait_for_ready(timeout=60)
            self.ids.clear()
            self.prepare()
            emit("ready", python=sys.version.split()[0], executable=sys.executable,
                 restarted=True)
        elif cmd == "shutdown":
            raise SystemExit(0)

    # ---- kernel messages -------------------------------------------------

    def our_id(self, msg):
        parent = msg.get("parent_header", {}).get("msg_id")
        return parent in self.ids, self.ids.get(parent)

    def on_iopub(self, msg):
        kind = msg["header"]["msg_type"]
        content = msg["content"]
        known, ide_id = self.our_id(msg)
        if kind == "status":
            if known and isinstance(ide_id, int):
                emit("busy" if content["execution_state"] == "busy" else "idle", id=ide_id)
            return
        if not known or ide_id is None or not isinstance(ide_id, int):
            return
        if kind == "execute_input":
            emit("input_echo", id=ide_id, count=content.get("execution_count"))
        elif kind == "stream":
            emit("stream", id=ide_id, name=content["name"], text=content["text"])
        elif kind in ("display_data", "execute_result", "update_display_data"):
            # The whole bundle: a notebook keeps every format; the console
            # picks text and pictures. Widgets' state is too big to carry.
            data = {key: value for key, value in content.get("data", {}).items()
                    if not key.startswith("application/vnd.jupyter.widget")}
            emit("display", id=ide_id, data=data, metadata=content.get("metadata", {}),
                 result=kind == "execute_result",
                 count=content.get("execution_count"))
        elif kind == "error":
            emit("exception", id=ide_id, ename=content["ename"],
                 evalue=content["evalue"], traceback=content["traceback"])
        elif kind == "clear_output":
            emit("clear", id=ide_id)

    def on_shell(self, msg):
        kind = msg["header"]["msg_type"]
        known, ide_id = self.our_id(msg)
        if not known:
            return
        if kind == "complete_reply":
            self.ids.pop(msg["parent_header"]["msg_id"], None)
            content = msg["content"]
            types = {}
            for item in content.get("metadata", {}).get("_jupyter_types_experimental", []):
                types[item.get("text")] = item.get("type", "")
            matches = content.get("matches", []) if content.get("status") == "ok" else []
            emit("complete", request=ide_id[1], start=content.get("cursor_start", 0),
                 end=content.get("cursor_end", 0),
                 items=[{"text": m, "type": types.get(m, "")} for m in matches[:200]])
            return
        if kind != "execute_reply":
            return
        content = msg["content"]
        parent = msg["parent_header"]["msg_id"]
        self.ids.pop(parent, None)
        if isinstance(ide_id, tuple) and ide_id[0] == "table":
            found = content.get("user_expressions", {}).get("table", {})
            page = {"error": "Не удалось прочитать таблицу."}
            if found.get("status") == "ok":
                try:
                    page = json.loads(ast.literal_eval(found["data"]["text/plain"]))
                except (KeyError, ValueError, SyntaxError):
                    pass
            elif found.get("evalue"):
                page = {"error": "%s: %s" % (found.get("ename"), found.get("evalue"))}
            emit("table", request=ide_id[1], name=ide_id[2], **page)
        elif ide_id == "variables":
            found = content.get("user_expressions", {}).get("vars", {})
            items = []
            if found.get("status") == "ok":
                text = found.get("data", {}).get("text/plain", "''")
                try:
                    items = json.loads(ast.literal_eval(text))
                except (ValueError, SyntaxError):
                    items = []
            emit("variables", items=items)
        elif isinstance(ide_id, int):
            emit("done", id=ide_id, status=content.get("status"),
                 count=content.get("execution_count"))

    def on_stdin(self, msg):
        if msg["header"]["msg_type"] == "input_request":
            content = msg["content"]
            emit("stdin", prompt=content.get("prompt", ""),
                 password=bool(content.get("password")))

    # ---- main loop -------------------------------------------------------

    def read_commands(self):
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                self.commands.put(json.loads(line))
            except ValueError:
                continue
        self.commands.put({"cmd": "shutdown"})

    def run(self):
        threading.Thread(target=self.read_commands, daemon=True).start()
        self.start()
        channels = (
            (self.kc.iopub_channel, self.on_iopub),
            (self.kc.shell_channel, self.on_shell),
            (self.kc.stdin_channel, self.on_stdin),
        )
        alive_check = time.monotonic()
        while True:
            try:
                command = self.commands.get(timeout=0.02)
            except queue.Empty:
                command = None
            if command is not None:
                self.handle_command(command)
            for channel, handler in channels:
                while channel.msg_ready():
                    handler(channel.get_msg(timeout=0))
            if time.monotonic() - alive_check > 1.0:
                alive_check = time.monotonic()
                if not self.km.is_alive():
                    emit("died")
                    self.km.restart_kernel(now=True)
                    self.kc.wait_for_ready(timeout=60)
                    self.ids.clear()
                    self.prepare()
                    emit("ready", python=sys.version.split()[0],
                         executable=sys.executable, restarted=True)


def main():
    bridge = Bridge()
    try:
        bridge.run()
    except SystemExit:
        pass
    except Exception as err:  # the IDE shows it instead of a silent stop
        emit("fatal", reason="crash", message="%s: %s" % (type(err).__name__, err))
    finally:
        bridge.stop()


if __name__ == "__main__":
    main()

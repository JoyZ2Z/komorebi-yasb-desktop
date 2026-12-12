"""Replay unmodified live listener/feed methods in memory. No GUI, pipe or command."""
import ast,json,logging,ctypes,os
from pathlib import Path
from types import SimpleNamespace as NS
folder=Path(__file__).resolve().parents[1]/'patches/yasb'
def method(file, name):
    tree=ast.parse((folder/(file+'.py')).read_text(encoding='utf-8-sig'))
    node,=[m for m in ast.walk(tree) if isinstance(m,ast.FunctionDef) and m.name==name]
    node.decorator_list=[]
    env=dict(uuid=__import__("uuid"), os=os,logger=logging,json=json,logging=logging,create_string_buffer=ctypes.create_string_buffer,
             as_node=lambda x:x if isinstance(x,dict) else None,as_list=lambda x:x if isinstance(x,list) else None)
    exec(compile(ast.Module([node],type_ignores=[]),file,'exec'),env)
    return env[name]
listen=method('event_listener','_listen')
receive=method('workspaces','_receive')
def run(phases,active=None):
    result=[]
    feed=NS(_stopping=False,state=None,viewport_state=None,_publish=NS(isActive=lambda:True))
    def emit(value):
        receive(feed,value)
        result.append((feed.viewport_state or {}).get('i'))
    inputs=iter(enumerate(phases))
    def read(*_):
        pair=next(inputs,None)
        if pair is None:
            obj._app_running=False
            return None
        i,phase=pair
        ev={'type':'PanGesture','content':phase} if phase else {'type':'FocusChange'}
        return json.dumps({'event':ev,'state':{'monitors':{'elements':[{}]},'i':i,**({'pan_active':active[i]} if active is not None else {})}}).encode()
    obj=NS(_pipe_prefix="test",buffer_size=128,_app_running=True,pipe=1,_create_pipe=lambda:None,
           _wait_until_komorebi_online=lambda:None,_close_pipe=lambda:None,
           _read_message=read,state_changed=NS(emit=emit))
    listen(obj)
    print(phases,'visible viewport revisions, then disconnect:',result)
    return result
for phase in ('End','Cancel'):
    assert run([None,'Begin',phase,None])==[0,0,2,3,None]
assert run([None,'Begin',None,None])==[0,0,0,0,None]
assert run([None,'Begin',None,'Begin','End'])==[0,0,0,0,4,None]
# A new snapshot repairs a lost terminal event without unfreezing mid-gesture.
assert run([None,'Begin',None,None],[False,True,True,False])==[0,0,0,3,None]
assert run([None,None,None],[False,True,False])==[0,0,2,None]

project = method("workspaces", "_stack_snapshot")
ring = lambda *a: {"elements": list(a), "focused": len(a) - 1}
desk = {"containers": ring({"windows":ring({"hwnd":1},{"hwnd":2})}), "floating_windows":ring({"hwnd":5})}
assert project(desk)==dict(stackSize=2,stackIndex=1,tiledHwnd=2,floatCount=1)
desk["monocle_container"]={"windows":ring({"hwnd":3})}
assert project(desk)["tiledHwnd"]==3
assert project({})==dict(stackSize=0,stackIndex=-1,tiledHwnd=0,floatCount=-1)
assert project({"floating_windows":ring()})["floatCount"]==0
print("Stack snapshots: regular, monocle, missing and empty passed")

# Subscription timeout on CLI exit need not mean the server missed the request.
subscribe = method("event_listener", "_wait_until_komorebi_online")
for failures, expected in [(0, []), (2, [0.25, 0.5]), (7, [0.25, 0.5, 1, 2, 4, 5, 5])]:
    running = iter([False] * failures + [True])
    subscribe.__globals__["is_process_running"] = lambda _: next(running)
    waits, connects = [], []
    listener = NS(_app_running=True, pipe=7, pipe_name="test",
                  _stop_event=NS(wait=waits.append),
                  _komorebic=NS(wait_until_subscribed_to_pipe=lambda _: (b"Komorebi subscription timed out.", NS(returncode=1))),
                  _connect_pipe=lambda p: connects.append(p) or True)
    subscribe(listener)
    assert waits == expected and connects == [7]

wait = method("event_listener", "_wait")
for result in [0, 1, 258]:
    events = []
    wait.__globals__.update(
        HANDLE=ctypes.c_void_p, INFINITE=0xffffffff, WAIT_OBJECT_0=0, WAIT_FAILED=0xffffffff,
        WaitForMultipleObjects=lambda n, h, all_, timeout: events.append(timeout) or result,
        byref=lambda ref: ref, CancelIoEx=lambda p, o: events.append("cancel"),
        GetOverlappedResult=lambda p, o, block: events.append("drain"))
    listener = NS(_io_event=1, _wake=2, _app_running=result != 1)
    try:
        assert wait(listener, 7, None, connecting=True) == (result == 0)
        assert result != 258
    except TimeoutError:
        assert result == 258
    assert events == ([2500] if not result else [2500, "cancel", "drain"])
print("Subscription handoff, backoff, cancellation and timeout passed")

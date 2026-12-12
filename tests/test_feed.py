"""Replay unmodified live listener/feed methods in memory. No GUI, pipe or command."""
import ast,json,logging,ctypes,os
from pathlib import Path
from types import SimpleNamespace as NS
folder=Path(__file__).resolve().parents[1]/'patches/yasb'
def method(file, name):
    tree=ast.parse((folder/(file+'.py')).read_text(encoding='utf-8-sig'))
    node,=[m for m in ast.walk(tree) if isinstance(m,ast.FunctionDef) and m.name==name]
    node.decorator_list=[]
    env=dict(os=os,logger=logging,json=json,logging=logging,create_string_buffer=ctypes.create_string_buffer,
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
    obj=NS(buffer_size=128,_app_running=True,pipe=1,_create_pipe=lambda:None,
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

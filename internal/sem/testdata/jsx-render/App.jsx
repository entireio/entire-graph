import Lead from './library'
import { Child, Label as Badge, Unused } from './library'
import * as Menu from './library'
import Anonymous from './Card'
import { Ambiguous, Icon as Glyph } from './barrel'
function Local() { return null }
class Panel { render() { return <Local/> } }
const Arrow = () => null
function div() { return null }
const Buttons = { Action() { return null } }
export function App() {
  Local()
  return <div>
    <Child />
    <Lead><Badge /><Glyph/></Lead>
    <Menu.Item />
    <Local/><Panel/><Arrow/>
    <Child
      title="again" />
    <Anonymous/><Buttons.Action/>
    <Menu.Missing/><Menu.Private/><Other.Child/><Ambiguous/>
  </div>
}
function Shadow({ Child }, Menu, Local) {
  return <><Child/><Menu.Item/><Local/></>
}
function Block() {
  { const Badge = null; return <Badge/> }
}
function Outside() {
  function Inner() { return <Child/> }
  return null
}
function Many() {
  Local()
  return <><Local/><Local/><Local/><Local/><Local/><Local/><Local/><Local/><Local/></>
}
function Text() { return "<Child/>" }
class Dialog { static Open() { return null } Close() { return null } }
const Outer = { inner: { Dismiss() { return null } } }
function Actions() { return <><Dialog.Open/><Dialog.Close/><Outer.Dismiss/></> }
import { Menu as List } from './library'
import Tools from './Toolbar'
class Tabs {
  static Tab = () => null
  static Pane = function() { return null }
  Instance = () => null
}
function MemberCalls() {
  Dialog.Open()
  return <Dialog.Open/>
}
function Fields() { return <><Tabs.Tab/><Tabs.Pane/><Tabs.Instance/></> }
function Imported() {
  return <>
    <List.Entry/><List.Button/><List.Instance/>
    <Tools.Entry/><Tools.Button/><Tools.Instance/>
    <Menu.Hidden/>
  </>
}
function Shadowed(List, Tools) { return <><List.Entry/><Tools.Button/></> }
function Multiple() { return <><Menu.Second/><Menu.Third/><Menu.Other/></> }
import * as UI from './library'
function Namespace() {
  return <>
    <UI.Menu.Entry/><UI.Menu.Button/>
    <UI.Menu.Entry/><UI.Menu.Instance/><UI.Menu.Missing/>
    <List.Menu.Entry/><Dialog.Menu.Open/><UI.Menu.Entry.Nested/>
  </>
}
function ShadowUI(UI) { return <UI.Menu.Entry/> }

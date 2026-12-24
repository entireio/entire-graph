src/App.js imports Button from './ui' and renders `<Button />` in App, with
the IMPORTS edge resolved, but there is no CALLS edge from App to ui.tsx
Button. Equivalent JSX in page.tsx produces CALLS to Button and Card. Correct
output would emit CALLS App -> Button.

check: lacks CALLS JavaScript:src/App.js:function:App -> TypeScript:src/ui.tsx:function:Button

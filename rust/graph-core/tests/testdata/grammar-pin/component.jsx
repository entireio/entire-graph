// Valid JavaScript constructs that the pinned grammar must keep.
// pin: function Button
// pin: function Wrapper
export function Button({ label }) {
  return <button>{label}</button>;
}

export const Wrapper = ({ children }) => <>{children}</>;

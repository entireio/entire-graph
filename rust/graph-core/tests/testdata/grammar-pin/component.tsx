// Valid TypeScript constructs that the pinned grammar must keep.
// pin: class Panel
// pin: field Props.title
// pin: function Card
// pin: function List
// pin: interface Props
// pin: method Panel.render
import React from "react";

interface Props { title: string }

export function Card({ title }: Props) {
  return <div className="card">{title}</div>;
}

export const List = <T,>(props: { items: T[] }) => <ul>{props.items.length}</ul>;

export class Panel extends React.Component<Props> {
  render() { return <section>{this.props.title}</section>; }
}

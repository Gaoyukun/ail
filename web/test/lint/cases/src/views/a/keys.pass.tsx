interface Item {
  readonly id: string;
  readonly label: string;
}

export const List = ({ items }: { readonly items: readonly Item[] }) => (
  <ul>
    {items.map((item) => (
      <li key={item.id}>{item.label}</li>
    ))}
  </ul>
);

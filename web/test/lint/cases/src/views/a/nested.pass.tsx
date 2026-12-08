const Row = ({ text }: { readonly text: string }) => <li>{text}</li>;

export const List = ({ items }: { readonly items: readonly string[] }) => (
  <ul>
    {items.map((item) => (
      <Row key={item} text={item} />
    ))}
  </ul>
);

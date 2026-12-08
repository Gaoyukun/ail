export const List = ({ items }: { readonly items: readonly string[] }) => {
  const Row = ({ text }: { readonly text: string }) => <li>{text}</li>;
  return (
    <ul>
      {items.map((item) => (
        <Row key={item} text={item} />
      ))}
    </ul>
  );
};

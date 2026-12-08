export const Raw = ({ html }: { readonly html: string }) => <div dangerouslySetInnerHTML={{ __html: html }} />;

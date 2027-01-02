// No post at an address is nothing unusual: post.html says so itself (`$meta.post.error`).
document.addEventListener('sn-error', (event) => {
  if ((event as CustomEvent<{ resource?: string }>).detail.resource == 'post') event.preventDefault();
});

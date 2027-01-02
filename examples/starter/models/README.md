# Content types as files

Empty at first: you create content types in the admin, and hazel keeps them in its database. To keep one in git with
your site, choose "Download as model file" on its page under Admin, Content types, put the file here and run
`docker compose restart`. From then on, the type is changed in the file.

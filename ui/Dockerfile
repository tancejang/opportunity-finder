FROM node:20-alpine

WORKDIR /app
COPY ui/server.js /app/server.js
COPY ui/public /app/public

EXPOSE 5173
CMD ["node", "server.js"]

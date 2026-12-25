#!/usr/bin/env bash
# TEMPORARY: print small versions of the screenshots into the job log
for file in $(find "$@" -name '*.png' | sort); do
  ffmpeg -v error -y -i "$file" -vf "scale='min(1000,iw)':-2" -q:v 6 small.jpg || continue
  echo "IMAGE $file"; base64 < small.jpg | tr -d '\r\n' | fold -w 4000; echo; echo "ENDIMAGE"
done

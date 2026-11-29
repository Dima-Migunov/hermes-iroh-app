import { pathToFileURL } from 'node:url'
import { writeUpdaterManifest } from './release-assets.mjs'

function parseArguments(argv) {
  const options = { directory: 'release', version: undefined, repository: undefined }

  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index]
    const value = argv[index + 1]

    if (argument === '--directory') {
      if (!value) throw new Error('--directory requires a path.')
      options.directory = value
      index += 1
    } else if (argument === '--version') {
      if (!value) throw new Error('--version requires a value.')
      options.version = value.replace(/^v/, '')
      index += 1
    } else if (argument === '--repository') {
      if (!value) throw new Error('--repository requires a value.')
      options.repository = value
      index += 1
    } else {
      throw new Error(`Unknown argument: ${argument}`)
    }
  }

  if (!options.version) throw new Error('--version is required.')
  return options
}

async function main() {
  const { directory, version, repository } = parseArguments(process.argv.slice(2))
  const manifest = await writeUpdaterManifest({ directory, version, repository })
  console.log(`Wrote ${directory}/latest.json for version ${manifest.version}`)
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(`::error::${error.message}`)
    process.exit(1)
  })
}
